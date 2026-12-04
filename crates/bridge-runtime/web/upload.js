// A file for the agent: attached, sent in signed chunks, answered.
// One of the page's plain scripts; index.html says the order they run in.

"use strict";

// --- a file for the agent ---------------------------------------------------
//
// A file goes up in chunks on the signed stream, each one its own signed
// command, the next sent only once the bridge took the last — so a large file
// never queues ahead of the page's other frames for long. The bridge saves it
// in the workspace and tells the agent where; the words typed with it go along
// as the message. Its caps are the bridge's: 25 MB, and a partial upload idle
// for a minute is dropped.
//
// The file carries an id of its own, chosen when it is attached, and the
// bridge answers it once the file is in the session (`input-ack`) or could
// not be (`input-failed`). Until then it stays attached: sent again, under
// the same id, a file that did arrive is only acknowledged again.

const MAX_FILE_BYTES = 25 * 1024 * 1024;
// Base64 per chunk: with the command around it and its signature, a frame
// stays well inside the 256 KiB the stream accepts.
const FILE_CHUNK_CHARS = 180000;
// The bridge's own waits are shorter: a minute for a piece, then saving.
const ANSWER_MS = 60000;
let attached = null;
let attachedId = null;
let sending = false;
/** inputId → resolve(null on arrival, the `input-failed` otherwise). */
const fileAnswers = new Map();

function attach(file) {
  if (!file) return;
  if (sending) return notify("A file is still being sent.");
  if (file.size > MAX_FILE_BYTES) return notify(`${file.name} is over the 25 MB a file may be.`);
  attached = file;
  attachedId = crypto.randomUUID();
  drawAttachment();
}

/** `progress`: a percentage while the pieces go up, "answer" once they are all sent. */
function drawAttachment(progress) {
  $("attachment").hidden = !attached;
  drawQueueButton();
  $("attach").disabled = sending;
  $("send").disabled = sending;
  $("attachment-remove").hidden = sending;
  if (!attached) return;
  $("attachment-name").textContent = attached.name || "file";
  $("attachment-state").textContent =
    progress === "answer" ? "delivering…" : progress != null ? `sending ${progress}%` : size(attached.size);
}

/** Ids of files this page sent: a piece already on its way when the file
 *  settled is answered too, and that answer is not news. */
const sentFiles = new Set();

/** Hand the bridge's answer to the file waiting on it; false when it is not a file's. */
function fileAnswered(inputId, failure) {
  if (!inputId || !sentFiles.has(inputId)) return false;
  const resolve = fileAnswers.get(inputId);
  fileAnswers.delete(inputId);
  if (resolve) resolve(failure);
  return true;
}

function whyNot(failure) {
  if (failure.reason === "file") return failure.detail || "the bridge could not receive it";
  return failure.reason === "no-session" ? "the bridge knows no such session" : "the session is not running";
}

function size(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/** The file's bytes as base64, without the `data:` prefix. */
function base64Of(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).replace(/^data:[^,]*,/, ""));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

async function sendFile(sessionId, file, text) {
  const session = (heartbeat?.sessions || []).find((s) => s.id === sessionId);
  if (session?.state === "offline") return notify("The session is not running.");
  sending = true;
  drawAttachment(0);
  try {
    let data;
    try {
      data = await base64Of(file);
    } catch {
      return notify(`${file.name} could not be read.`);
    }
    // The words ride in the first chunk, so it carries that much less of the
    // file: the frame cap is in bytes, after the body is escaped once more as
    // a string in the frame.
    const textBytes = new TextEncoder().encode(JSON.stringify(JSON.stringify(text))).length;
    if (textBytes > FILE_CHUNK_CHARS / 2) return notify("The message is too long to go with a file; send it on its own.");
    const ends = [];
    for (let end = FILE_CHUNK_CHARS - textBytes; ; end += FILE_CHUNK_CHARS) {
      ends.push(Math.min(end, data.length));
      if (end >= data.length) break;
    }
    const total = ends.length;
    const uploadId = crypto.randomUUID();
    const inputId = attachedId;
    sentFiles.add(inputId);
    // Armed before the first piece: a session that stopped answers that one.
    let settled = false;
    let failure = null;
    const answered = new Promise((resolve) => fileAnswers.set(inputId, resolve)).then((f) => {
      settled = true;
      failure = f;
    });
    try {
      for (let i = 0; i < total && !settled; i++) {
        const answer = await link.command({
          type: "upload-file",
          sessionId,
          uploadId,
          filename: file.name || "file",
          mimeType: file.type || "application/octet-stream",
          base64Data: data.slice(i === 0 ? 0 : ends[i - 1], ends[i]),
          text: i === 0 ? text : "",
          chunkIndex: i,
          totalChunks: total,
          inputId,
        });
        if (!answer.accepted) return notify(`${file.name} was not sent: ${answer.message || "the bridge did not take it"}.`);
        drawAttachment(Math.round(((i + 1) / total) * 100));
      }
      if (!settled) {
        drawAttachment("answer");
        let timer;
        await Promise.race([answered, new Promise((resolve) => (timer = setTimeout(resolve, ANSWER_MS)))]);
        clearTimeout(timer);
      }
    } finally {
      fileAnswers.delete(inputId);
    }
    if (!settled) {
      return notify(`No answer about ${file.name} yet. It may still arrive; sending it again will not deliver it twice.`);
    }
    if (failure) return notify(`${file.name} did not reach the session: ${whyNot(failure)}.`);
    if (attached === file) attached = null;
    if ($("input").value === text) $("input").value = "";
  } finally {
    sending = false;
    // A send that failed after another session was opened leaves nothing
    // attached there: the file was chosen for the session it was sent to.
    if (attached === file && selected !== sessionId) attached = null;
    drawAttachment();
  }
}

$("attach").addEventListener("click", () => $("file").click());
$("file").addEventListener("change", () => {
  attach($("file").files[0]);
  $("file").value = "";
});
$("attachment-remove").addEventListener("click", () => {
  attached = null;
  drawAttachment();
});
$("input").addEventListener("paste", (event) => {
  const file = [...(event.clipboardData?.files || [])][0];
  if (!file) return;
  event.preventDefault();
  attach(file);
});
for (const name of ["dragenter", "dragover"]) {
  $("session-view").addEventListener(name, (event) => {
    if (!event.dataTransfer?.types?.includes("Files")) return;
    event.preventDefault();
    $("session-view").classList.add("dropping");
  });
}
$("session-view").addEventListener("dragleave", (event) => {
  if (!$("session-view").contains(event.relatedTarget)) $("session-view").classList.remove("dropping");
});
// A file dropped anywhere else would make the browser open it in place of the
// page.
for (const name of ["dragover", "drop"]) {
  document.addEventListener(name, (event) => {
    if (event.dataTransfer?.types?.includes("Files")) event.preventDefault();
  });
}
$("session-view").addEventListener("drop", (event) => {
  $("session-view").classList.remove("dropping");
  const file = [...(event.dataTransfer?.files || [])][0];
  if (!file) return;
  event.preventDefault();
  attach(file);
});
$("input").addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    $("composer").requestSubmit();
  }
});
