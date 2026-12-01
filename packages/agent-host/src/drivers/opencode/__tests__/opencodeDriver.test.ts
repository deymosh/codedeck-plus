/**
 * OpenCodeSession against a fake v2 client: how the session ends (it must
 * never hang), how OpenCode's event stream becomes session events, and how
 * its permission asks and its question forms reach the bridge.
 *
 * V2's stream is one event per thing that happens, with the payload flat on
 * `data`, and its client answers values (throwing on failure) rather than
 * `{ data, error }` envelopes — both are what these fakes stand in for.
 */
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import * as path from 'node:path';
import { afterEach, describe, it, expect, vi } from 'vitest';
import type { OpenCodeClient } from '@opencode/client';
import { OpenCodeDriver } from '../driver';
import { openCodeContext, pickDefaultModel, reasoningLevels, toFormAnswer, toQuestionSpecs } from '../format';
import type { StartSession } from '../../../sdk/types';
import { PARTIAL_INTERVAL_MS } from '../../../sdk/partial';
import { recordingContext, type Handlers } from '../../../sdk/__tests__/context';
import { fakeOpenCode } from './fakeServer';

type V2 = Record<string, unknown> & { type: string; data?: Record<string, unknown> };

/** The fake client's calls are mocks; the client type itself is the real
 *  one, so this is how a test scripts one of them. */
const asMock = (fn: unknown): ReturnType<typeof vi.fn> => fn as ReturnType<typeof vi.fn>;

const AGENT_RULES: Record<string, Array<{ action: string; resource: string; effect: string }>> = {
  build: [{ action: '*', resource: '*', effect: 'allow' }, { action: 'read', resource: '*.env', effect: 'ask' }],
  plan: [{ action: '*', resource: '*', effect: 'allow' }, { action: 'edit', resource: '*', effect: 'deny' }, { action: 'edit', resource: '/plans/*', effect: 'allow' }],
};

/** An agent as v2 lists it. `build` and the custom `review` are the ones a
 *  session can run as; `plan` is the driver's own Plan mode agent, and the
 *  subagents and hidden ones are not configurations a session runs as. */
interface AgentRow {
  id: string;
  name: string;
  mode: 'primary' | 'subagent' | 'all';
  hidden: boolean;
  description?: string;
  color?: string;
}

const BUILTIN_AGENTS: AgentRow[] = [
  { id: 'build', name: 'Build', mode: 'primary', hidden: false },
  { id: 'plan', name: 'Plan', mode: 'primary', hidden: false },
  { id: 'general', name: 'General', mode: 'subagent', hidden: false },
  { id: 'explore', name: 'Explore', mode: 'subagent', hidden: false },
  { id: 'compaction', name: 'Compaction', mode: 'all', hidden: true },
];
const ALL_AGENTS: AgentRow[] = [
  ...BUILTIN_AGENTS,
  { id: 'review', name: 'review', mode: 'primary', hidden: false, description: 'Reviews code', color: '#E5C07B' },
];

function agentApi(rows: () => AgentRow[]) {
  return {
    get: vi.fn(async ({ agentID }: { agentID: string }) => {
      const found = rows().find((a) => a.id === agentID);
      if (!found) throw Object.assign(new Error(`no agent ${agentID}`), { name: 'AgentNotFoundError' });
      return { location: { directory: '/tmp' }, data: { ...found, request: {}, permissions: AGENT_RULES[agentID] ?? [] } };
    }),
    list: vi.fn(async () => ({
      location: { directory: '/tmp' },
      data: rows().map((a) => ({ ...a, request: {}, permissions: [] })),
    })),
  };
}

/** A client whose event stream yields `events`, then closes (a test
 *  convenience: 2.1.4's stream stays open, and `holdStream` is what the
 *  lifecycle tests use to keep it open and close or fail it themselves). The
 *  rest is the shared verified fake. */
function clientWith(events: V2[], over: Record<string, unknown> = {}): OpenCodeClient {
  return fakeOpenCode({ events: events as never, holdStream: false, over }).client;
}

function start(client: OpenCodeClient, overrides: Partial<StartSession> = {}, handlers: Handlers = {}) {
  const ctx = recordingContext(handlers);
  OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp', ...overrides }, ctx);
  return ctx;
}

/** The events 2.1.4 sends for one assistant turn: the execution starting, the
 *  model's text, and the execution succeeding. (It does not send
 *  `session.idle` for that turn; the driver handles that too, and the tests
 *  below use it where a turn is ended without an execution result.) */
const turn = (text: string, sessionID = 'ses_1'): V2[] => [
  { type: 'session.execution.started', data: { sessionID } },
  { type: 'session.step.started', data: { sessionID, assistantMessageID: 'm1', agent: 'build', model: { providerID: 'opencode', id: 'exo-free' }, started: 0 } },
  { type: 'session.text.ended', data: { sessionID, assistantMessageID: 'm1', ordinal: 0, text } },
  { type: 'session.execution.succeeded', data: { sessionID } },
];

describe('OpenCode session lifecycle', () => {
  it('reports its conversation id, becomes ready, and ends normally when the client aborts the stream', async () => {
    // `clientWith` closes after its script, the clean end a client abort
    // gives (verified: 2.1.4's iterator returns, it does not throw).
    const ctx = start(clientWith([]));
    expect(await ctx.ended()).toEqual({ type: 'ended' });
    expect(ctx.events).toContainEqual({ type: 'info', nativeSessionId: 'ses_1', mode: 'ask', persona: 'build' });
    expect(ctx.events.findIndex((e) => e.type === 'ready')).toBeLessThan(ctx.events.findIndex((e) => e.type === 'ended'));
  });

  it('creates the session on the model and permission ruleset the mode implies', async () => {
    const client = clientWith([]);
    const ctx = start(client);
    await ctx.ended();
    expect(client.session.create).toHaveBeenCalledWith(
      expect.objectContaining({
        location: { directory: '/tmp' },
        // Ask mode: v2's own default would allow everything and never ask.
        permissions: [{ action: '*', resource: '*', effect: 'ask' }],
      }),
    );
  });

  it('ends with the error when the server cannot create the session', async () => {
    const server = fakeOpenCode({
      holdStream: true,
      over: { session: { create: vi.fn(async () => { throw new Error('connection refused'); }) } },
    });
    const ctx = start(server.client);
    expect(await ctx.ended()).toEqual({ type: 'ended', error: 'OpenCode session.create failed: connection refused' });
    expect(ctx.events.some((e) => e.type === 'ready')).toBe(false);
  });

  it('keeps the stream open for the session\'s life, and closes it cleanly on an abort', async () => {
    // 2.1.4's stream does not end after a turn; the end comes from the
    // client's abort (or the server dying, below).
    const server = fakeOpenCode({ holdStream: true });
    const ctx = start(server.client);
    await ctx.waitFor((e) => e.type === 'ready');
    server.push({
      type: 'session.text.ended',
      data: { sessionID: 'ses_1', assistantMessageID: 'm1', ordinal: 0, text: 'still here' },
    });
    await ctx.waitFor((e) => e.type === 'entries' && e.entries.some((x) => x.entryType === 'text'));
    expect(ctx.events.some((e) => e.type === 'ended')).toBe(false);
    server.endStream();
    expect(await ctx.ended()).toEqual({ type: 'ended' });
  });

  it('ends with the error when the server is killed under the stream', async () => {
    // Verified: a server that stops makes the iterator throw (a transport
    // ClientError), which is what the bridge resumes the session from.
    const server = fakeOpenCode({ holdStream: true });
    const ctx = start(server.client);
    await ctx.waitFor((e) => e.type === 'ready');
    server.failStream(new Error('Transport: terminated'));
    expect(await ctx.ended()).toEqual({ type: 'ended', error: 'Transport: terminated' });
  });
});

describe('OpenCode forking a conversation', () => {
  const META = '\n\n<!-- emit-session-meta: … -->';
  const conversation = () =>
    fakeOpenCode({
      holdStream: true,
      session: { id: 'ses_src' },
      messages: {
        ses_src: [
          { id: 'msg_1', text: `alpha one${META}` },
          { id: 'msg_2', text: 'beta two' },
          { id: 'msg_3', text: 'beta two' },
        ],
      },
    });

  it('runs on a copy cut before the prompt, found on any page, and leaves the source alone', async () => {
    const server = conversation();
    // One message per page, as the live probe paged.
    const list = server.client.message.list;
    server.client.message.list = vi.fn((input: Parameters<typeof list>[0]) =>
      list(input.cursor ? input : { ...input, limit: 1 }),
    ) as unknown as typeof list;
    const ctx = start(server.client, { fork: { from: 'ses_src', text: 'beta two', occurrence: 1 } });
    await ctx.waitFor((e) => e.type === 'ready');

    expect(server.client.session.fork).toHaveBeenCalledWith({ sessionID: 'ses_src', before: 'msg_3' });
    const copy = (server.client.session.fork as ReturnType<typeof vi.fn>).mock.results[0]!.value as Promise<{ id: string }>;
    const copyId = (await copy).id;
    expect(ctx.events).toContainEqual(expect.objectContaining({ type: 'info', nativeSessionId: copyId }));
    expect(copyId).not.toBe('ses_src');
    expect(server.state.messages.get(copyId)!.map((m) => m.id)).toEqual(['msg_1', 'msg_2']);
    expect(server.state.messages.get('ses_src')).toHaveLength(3);
    expect(server.client.session.create).not.toHaveBeenCalled();
  });

  it('matches the first prompt under the request the bridge appended to it', async () => {
    const server = conversation();
    const ctx = start(server.client, { fork: { from: 'ses_src', text: 'alpha one', occurrence: 0 } });
    await ctx.waitFor((e) => e.type === 'ready');
    expect(server.client.session.fork).toHaveBeenCalledWith({ sessionID: 'ses_src', before: 'msg_1' });
  });

  it('ends with an error when the conversation has no such prompt', async () => {
    const server = conversation();
    const ctx = start(server.client, { fork: { from: 'ses_src', text: 'beta two', occurrence: 2 } });
    expect(await ctx.ended()).toMatchObject({ type: 'ended', error: expect.stringMatching(/no message "beta two" to fork from/) });
    expect(server.client.session.fork).not.toHaveBeenCalled();
    expect(server.client.session.create).not.toHaveBeenCalled();
  });
});

describe('OpenCode reverting to before a prompt', () => {
  const META = '\n\n<!-- emit-session-meta: … -->';
  /** Four prompts; the third repeats the second, and each writes files, so
   *  the snapshot at a boundary and the tree now differ. */
  const conversation = () =>
    fakeOpenCode({
      holdStream: true,
      session: { id: 'ses_1' },
      messages: {
        ses_1: [
          { id: 'msg_1', text: `alpha one${META}` },
          { id: 'msg_2', text: 'beta two', writes: { 'src/b.ts': 'beta', 'notes.txt': 'kept' } },
          { id: 'msg_3', text: 'beta two', writes: { 'src/b.ts': 'beta again' } },
          { id: 'msg_4', text: 'gamma three', writes: { 'src/c.ts': 'gamma' } },
        ],
      },
    });

  function sessionOf(client: OpenCodeClient) {
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    return { ctx, session };
  }

  it('restores the files the reverted turns changed and cuts the conversation before the prompt', async () => {
    const server = conversation();
    const { ctx, session } = sessionOf(server.client);
    await ctx.waitFor((e) => e.type === 'ready');

    // The second of two identical prompts: the turns after it changed
    // src/b.ts, and created src/c.ts; notes.txt was written before it.
    expect(await session.revert!({ text: 'beta two', occurrence: 1 })).toEqual(['src/b.ts', 'src/c.ts']);
    expect(server.client.session.revert.stage).toHaveBeenCalledWith({ sessionID: 'ses_1', messageID: 'msg_3', files: true });
    // The reverted prompts are no longer the conversation.
    expect(server.state.messages.get('ses_1')!.map((m) => m.id)).toEqual(['msg_1', 'msg_2']);
    expect(server.state.createdSessions.get('ses_1')!.revert).toBeUndefined();
    await session.end();
  });

  it('matches the first prompt under the request the bridge appended to it', async () => {
    const server = conversation();
    const { ctx, session } = sessionOf(server.client);
    await ctx.waitFor((e) => e.type === 'ready');
    expect(await session.revert!({ text: 'alpha one', occurrence: 0 })).toEqual(['src/b.ts', 'notes.txt', 'src/c.ts']);
    expect(server.client.session.revert.stage).toHaveBeenCalledWith({ sessionID: 'ses_1', messageID: 'msg_1', files: true });
    expect(server.state.messages.get('ses_1')).toEqual([]);
    await session.end();
  });

  it('rejects without touching the conversation when the prompt is not there', async () => {
    const server = conversation();
    const { ctx, session } = sessionOf(server.client);
    await ctx.waitFor((e) => e.type === 'ready');
    await expect(session.revert!({ text: 'beta two', occurrence: 2 })).rejects.toThrow(/no message "beta two" to go back to/);
    expect(server.client.session.revert.stage).not.toHaveBeenCalled();
    expect(server.state.messages.get('ses_1')).toHaveLength(4);
    await session.end();
  });

  it('refuses where OpenCode keeps no snapshot, leaving the session as it was', async () => {
    // No git repository: stage answers no snapshot and restores nothing, so
    // the revert is refused rather than done halfway.
    const server = fakeOpenCode({ holdStream: true, gitRepo: false, session: { id: 'ses_1' }, messages: { ses_1: [{ id: 'msg_1', text: 'alpha' }, { id: 'msg_2', text: 'beta' }] } });
    const { ctx, session } = sessionOf(server.client);
    await ctx.waitFor((e) => e.type === 'ready');
    await expect(session.revert!({ text: 'beta', occurrence: 0 })).rejects.toThrow(/snapshots a revert restores in a git repository/);
    expect(server.client.session.revert.clear).toHaveBeenCalledWith({ sessionID: 'ses_1' });
    expect(server.state.messages.get('ses_1')).toHaveLength(2);
    expect(server.state.createdSessions.get('ses_1')!.revert).toBeUndefined();
    await session.end();
  });

  it('does not count the prompts a staged undo took back', async () => {
    // An uncommitted /undo leaves its messages listed and names the cut;
    // the prompts from there on are not the conversation any more.
    const server = fakeOpenCode({
      holdStream: true,
      session: { id: 'ses_1', revert: { messageID: 'msg_4' } },
      messages: {
        ses_1: [
          { id: 'msg_1', text: 'alpha' },
          { id: 'msg_2', text: 'beta' },
          { id: 'msg_3', text: 'gamma' },
          { id: 'msg_4', text: 'gamma' },
        ],
      },
    });
    const { ctx, session } = sessionOf(server.client);
    await ctx.waitFor((e) => e.type === 'ready');
    await session.revert!({ text: 'gamma', occurrence: 0 });
    expect(server.client.session.revert.stage).toHaveBeenCalledWith({ sessionID: 'ses_1', messageID: 'msg_3', files: true });
    await session.end();
  });

  it('advertises that a revert restores shell changes too', () => {
    const info = OpenCodeDriver.withClient(conversation().client).info();
    expect(info.supports).toMatchObject({ revert: true, revertShell: true });
  });
});

describe('OpenCode resuming a conversation', () => {
  /** The session_restart notices the session reported. */
  const notices = (ctx: ReturnType<typeof start>) =>
    ctx.entries().filter((e) => e.entryType === 'notice') as Array<{ kind: string; text: string }>;

  it('starts a fresh conversation and says so when the server no longer has the session', async () => {
    // Verified against 2.1.4: `session.get` for an id the server does not
    // know throws `SessionNotFoundError` ("Session not found: <id>").
    const server = fakeOpenCode({ holdStream: false, sessionId: 'ses_new' });
    const ctx = start(server.client, { resume: 'ses_gone' });
    await ctx.ended();

    expect(notices(ctx)).toHaveLength(1);
    expect(notices(ctx)[0]).toMatchObject({ kind: 'session_restart' });
    expect(notices(ctx)[0]!.text).toMatch(/does not remember earlier turns/);
    // The phone must learn the id actually running: the one it asked to
    // resume no longer exists, and a silent swap would make it resume the
    // dead id again.
    expect(ctx.events).toContainEqual(expect.objectContaining({ type: 'info', nativeSessionId: 'ses_new' }));
    expect(server.client.session.create).toHaveBeenCalled();
    expect(ctx.logs.join('\n')).toMatch(/resume ses_gone not found server-side/);
  });

  it('ends with the error, not a lost-resume, when looking the session up fails', async () => {
    // Verified: an unreachable server is a `ClientError` ("Transport: fetch
    // failed"), not a not-found. Starting a fresh conversation on it would
    // throw the transcript away for a failure that says nothing about the
    // session, and the new session could not be created anyway.
    const server = fakeOpenCode({
      holdStream: true,
      over: {
        session: {
          get: vi.fn(async () => {
            throw Object.assign(new Error('Transport: fetch failed'), { name: 'ClientError' });
          }),
        },
      },
    });
    const ctx = start(server.client, { resume: 'ses_1' });
    expect(await ctx.ended()).toMatchObject({
      type: 'ended',
      error: expect.stringMatching(/could not look up session ses_1.*Transport: fetch failed/),
    });
    expect(notices(ctx)).toEqual([]);
    expect(server.client.session.create).not.toHaveBeenCalled();
  });
});

describe('OpenCode turn reporting', () => {
  it('reports the model text, and the turn running then idle', async () => {
    const ctx = start(clientWith(turn('hello there')));
    await ctx.ended();
    expect(ctx.entries()).toContainEqual(expect.objectContaining({ entryType: 'text', role: 'agent', text: 'hello there' }));
    expect(ctx.events.filter((e) => e.type === 'turn')).toEqual([
      { type: 'turn', state: 'running' },
      { type: 'turn', state: 'idle' },
    ]);
    // `session.idle` also ends the turn, but a turn completes once.
    expect(ctx.entries().filter((e) => e.entryType === 'turn_complete')).toHaveLength(1);
  });

  it('says a provider retry rather than leaving the turn looking slow', async () => {
    const ctx = start(clientWith([
      { type: 'session.status', data: { sessionID: 'ses_1', status: { type: 'retry', attempt: 2, message: 'rate limited', next: Date.now() + 5_000 } } },
    ]));
    await ctx.ended();
    expect(ctx.entries().find((e) => e.entryType === 'status')).toMatchObject({ entryType: 'status' });
  });

  it('reports a failed step as an error, once', async () => {
    const ctx = start(clientWith([
      { type: 'session.step.failed', data: { sessionID: 'ses_1', assistantMessageID: 'm1', error: { type: 'api', message: 'boom' } } },
      { type: 'session.execution.failed', data: { sessionID: 'ses_1', error: { type: 'api', message: 'boom' } } },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'error')).toEqual([expect.objectContaining({ text: 'boom' })]);
  });

  it('ignores another session\'s events', async () => {
    const ctx = start(clientWith(turn('not mine', 'ses_other')));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'text')).toEqual([]);
  });
});

describe('OpenCode session titles', () => {
  it('reports the title OpenCode gives it, each new one once, never the placeholder', async () => {
    const named = (title: string, sessionID = 'ses_1') => ({ type: 'session.renamed', data: { sessionID, title } });
    const ctx = start(clientWith([
      named('New session - 2026-10-08T10:00:00.000Z'),
      named('Fix the login redirect'),
      named('Fix the login redirect'),
      named('Other session', 'ses_other'),
    ]));
    await ctx.ended();
    expect(ctx.events.filter((e) => e.type === 'info' && 'title' in e)).toEqual([{ type: 'info', title: 'Fix the login redirect' }]);
  });
});

describe('OpenCode permissions', () => {
  const ask = (over: Record<string, unknown> = {}) => ({
    type: 'permission.asked',
    data: {
      id: 'per_1',
      sessionID: 'ses_1',
      action: 'shell',
      resources: ['git push origin main'],
      save: ['git push *'],
      source: { type: 'tool', messageID: 'm1', id: 'call_1' },
      ...over,
    },
  });

  it('reaches the bridge as a card, and an allow becomes OpenCode\'s `once`', async () => {
    const client = clientWith([ask()]);
    const ctx = start(client, {}, { permission: () => ({ outcome: 'selected', optionId: 'allow' }) });
    await ctx.ended();
    expect(ctx.permissions[0]).toMatchObject({ toolName: 'shell', kind: 'execute' });
    expect(ctx.permissions[0]!.description).toContain('git push origin main');
    expect(client.permission.reply).toHaveBeenCalledWith({ sessionID: 'ses_1', requestID: 'per_1', decision: 'once' });
  });

  it('"always in this project" becomes `always` only when OpenCode offered to save the rule', async () => {
    const client = clientWith([ask()]);
    const ctx = start(client, {}, { permission: () => ({ outcome: 'selected', optionId: 'allow_always' }) });
    await ctx.ended();
    expect(client.permission.reply).toHaveBeenCalledWith({ sessionID: 'ses_1', requestID: 'per_1', decision: 'always' });
    // The option names the rule OpenCode will save, wider than the call.
    expect(ctx.permissions[0]!.options.map((o) => o.label)).toContain('Always allow "git push *" in this project');

    const without = clientWith([ask({ save: [] })]);
    const none = start(without, {}, { permission: () => ({ outcome: 'selected', optionId: 'allow_always' }) });
    await none.ended();
    expect(without.permission.reply).toHaveBeenCalledWith({ sessionID: 'ses_1', requestID: 'per_1', decision: 'reject' });
  });

  it('a deny, and a cancelled card, both reject', async () => {
    const denied = clientWith([ask()]);
    const ctx = start(denied, {}, { permission: () => ({ outcome: 'selected', optionId: 'deny' }) });
    await ctx.ended();
    expect(denied.permission.reply).toHaveBeenCalledWith({ sessionID: 'ses_1', requestID: 'per_1', decision: 'reject' });

    const cancelled = clientWith([ask()]);
    const other = start(cancelled, {}, { permission: () => ({ outcome: 'cancelled', reason: 'timeout' }) });
    await other.ended();
    expect(cancelled.permission.reply).toHaveBeenCalledWith({ sessionID: 'ses_1', requestID: 'per_1', decision: 'reject' });
  });

  it('allows the question tool its own ask, so the form is the only card', async () => {
    // v2's question tool asks permission to ask before it raises the form —
    // the same call id, so a card for it would be answered and then reused as
    // the question's. The form's card is the ask the user acts on.
    const client = clientWith([ask({ action: 'question', resources: ['*'], source: { type: 'tool', messageID: 'm1', id: 'call_q' } })]);
    const ctx = start(client, { mode: 'ask' });
    await ctx.ended();
    expect(ctx.permissions).toEqual([]);
    expect(client.permission.reply).toHaveBeenCalledWith({ sessionID: 'ses_1', requestID: 'per_1', decision: 'once' });
  });

  it('the auto-approve mode answers without troubling the phone', async () => {
    const client = clientWith([ask()]);
    const ctx = start(client, { mode: 'default' });
    await ctx.ended();
    expect(ctx.permissions).toEqual([]);
    expect(client.permission.reply).toHaveBeenCalledWith({ sessionID: 'ses_1', requestID: 'per_1', decision: 'once' });
    expect(client.session.create).toHaveBeenCalledWith(
      expect.objectContaining({ permissions: [{ action: '*', resource: '*', effect: 'allow' }] }),
    );
  });
});

describe('OpenCode question forms', () => {
  const form = {
    type: 'form.created',
    data: {
      form: {
        id: 'frm_1',
        sessionID: 'ses_1',
        title: 'Questions',
        metadata: { kind: 'question', tool: { messageID: 'm1', id: 'call_q' } },
        fields: [
          { key: 'q0', type: 'string', title: 'Which colour?', options: [{ value: 'Red', label: 'Red' }, { value: 'Blue', label: 'Blue' }], custom: true },
        ],
      },
    },
  };

  it('becomes the bridge\'s question card, keyed by the question tool\'s call', async () => {
    const client = clientWith([form]);
    const ctx = start(client, {}, { question: () => ({ outcome: 'answered', answers: [{ type: 'selected', labels: ['Blue'] }] }) });
    await ctx.ended();
    expect(ctx.questions[0]!.requestId).toBe('call_q');
    expect(ctx.questions[0]!.questions[0]!.options?.map((o) => o.label)).toEqual(['Red', 'Blue']);
    expect(client.session.form.reply).toHaveBeenCalledWith({ sessionID: 'ses_1', formID: 'frm_1', answer: { q0: 'Blue' } });
  });

  it('a card nobody answers cancels the form, so OpenCode never waits', async () => {
    const client = clientWith([form]);
    const ctx = start(client);
    await ctx.ended();
    expect(client.session.form.cancel).toHaveBeenCalledWith({ sessionID: 'ses_1', formID: 'frm_1' });
    expect(client.session.form.reply).not.toHaveBeenCalled();
  });

  it('ignores a form that is not a question', async () => {
    const other = { type: 'form.created', data: { form: { id: 'f2', sessionID: 'ses_1', title: 'Auth', metadata: { kind: 'auth' }, fields: [] } } };
    const ctx = start(clientWith([other]));
    await ctx.ended();
    expect(ctx.questions).toEqual([]);
  });
});

describe('OpenCode sub-agents', () => {
  it('reports a sub-agent the parent left running as a background task', async () => {
    const ctx = start(clientWith([
      { type: 'session.tool.input.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', name: 'subagent' } },
      { type: 'session.tool.called', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', input: { agent: 'explore', description: 'find things' }, executed: false } },
      { type: 'session.created', data: { sessionID: 'ses_child', parentID: 'ses_1', projectID: 'p', location: { directory: '/tmp' }, slug: 'child', title: 'Child session' } },
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', content: [{ type: 'text', text: 'started' }], executed: false } },
    ]));
    await ctx.ended();
    expect(ctx.entries().find((e) => e.entryType === 'background_task')).toMatchObject({
      entryType: 'background_task',
      taskId: 'ses_child',
      title: 'find things',
      status: 'running',
      kind: 'agent',
    });
  });

  it('a sub-agent that ran to completion inside its call is not reported as a task', async () => {
    const ctx = start(clientWith([
      { type: 'session.tool.input.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', name: 'subagent' } },
      { type: 'session.tool.called', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', input: { agent: 'explore', description: 'find things' }, executed: false } },
      { type: 'session.created', data: { sessionID: 'ses_child', parentID: 'ses_1', projectID: 'p', location: { directory: '/tmp' }, slug: 'child', title: 'Child session' } },
      // The child finishes before the call that started it returns.
      { type: 'session.idle', data: { sessionID: 'ses_child' } },
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', content: [{ type: 'text', text: 'done' }], executed: false } },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'background_task')).toEqual([]);
  });

  /** What the live 2.0.28 server sends for one `subagent` call the parent
   *  waits on: the call, the child session it starts, and — before the call
   *  returns — the child's OWN execution ending. The child ends with
   *  `session.execution.succeeded`; it never sends the `session.idle` the
   *  fixtures above use, which is why this order is the one that matters. */
  const awaitedSubagent = (child: string): V2[] => [
    { type: 'session.tool.input.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', name: 'subagent' } },
    { type: 'session.tool.called', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', input: { agent: 'general', description: 'list files' }, executed: false } },
    { type: 'session.created', data: { sessionID: child, parentID: 'ses_1', projectID: 'p', location: { directory: '/tmp' }, slug: 'child', title: 'Child session' } },
    { type: 'session.execution.started', data: { sessionID: child } },
    { type: 'session.execution.succeeded', data: { sessionID: child } },
    { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', content: [{ type: 'text', text: 'done' }], executed: false } },
  ];

  it("a sub-agent's own execution ending is not the session's turn ending", async () => {
    const ctx = start(clientWith([
      { type: 'session.execution.started', data: { sessionID: 'ses_1' } },
      ...awaitedSubagent('ses_child'),
      { type: 'session.text.ended', data: { sessionID: 'ses_1', assistantMessageID: 'm1', ordinal: 0, text: 'done' } },
      { type: 'session.execution.succeeded', data: { sessionID: 'ses_1' } },
    ]));
    await ctx.ended();
    // The turn is the session's own execution: running once, idle at the end
    // the session itself reports — not at the sub-agent's end in the middle.
    expect(ctx.events.filter((e) => e.type === 'turn')).toEqual([
      { type: 'turn', state: 'running' },
      { type: 'turn', state: 'idle' },
    ]);
    // And a sub-agent that finished inside its call is not a task at all.
    expect(ctx.entries().filter((e) => e.entryType === 'background_task')).toEqual([]);
  });

  it("a sub-agent left running ends its task when its own execution does", async () => {
    const ctx = start(clientWith([
      { type: 'session.execution.started', data: { sessionID: 'ses_1' } },
      // The call returns while the child still works, so it is a task the
      // phone can stop (the helper's own `tool.success` comes later, so its
      // first four events are all that is taken here)...
      ...awaitedSubagent('ses_child').slice(0, 4),
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', content: [{ type: 'text', text: 'started' }], executed: false } },
      // ... and the child's own execution ending is where that task ends.
      { type: 'session.execution.succeeded', data: { sessionID: 'ses_child' } },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'background_task')).toEqual([
      expect.objectContaining({ taskId: 'ses_child', status: 'running' }),
      expect.objectContaining({ taskId: 'ses_child', status: 'completed' }),
    ]);
  });

  it("a sub-agent's own sub-agent does not take the next child's call", async () => {
    const ctx = start(clientWith([
      ...awaitedSubagent('ses_child').slice(0, 4),
      // The child calls a sub-agent of its own; that grandchild is announced
      // to the child, not to this session.
      { type: 'session.tool.input.started', data: { sessionID: 'ses_child', assistantMessageID: 'm2', id: 'call_g', name: 'subagent' } },
      { type: 'session.tool.called', data: { sessionID: 'ses_child', assistantMessageID: 'm2', id: 'call_g', input: { agent: 'explore', description: 'nested' }, executed: false } },
      { type: 'session.created', data: { sessionID: 'ses_grand', parentID: 'ses_child', projectID: 'p', location: { directory: '/tmp' }, slug: 'g', title: 'Grandchild' } },
      { type: 'session.execution.succeeded', data: { sessionID: 'ses_child' } },
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', content: [{ type: 'text', text: 'done' }], executed: false } },
      // A second sub-agent of ours, left running: its task names its own call.
      { type: 'session.tool.input.started', data: { sessionID: 'ses_1', assistantMessageID: 'm3', id: 'call_t', name: 'subagent' } },
      { type: 'session.tool.called', data: { sessionID: 'ses_1', assistantMessageID: 'm3', id: 'call_t', input: { agent: 'general', description: 'second' }, executed: false } },
      { type: 'session.created', data: { sessionID: 'ses_two', parentID: 'ses_1', projectID: 'p', location: { directory: '/tmp' }, slug: 'two', title: 'Two' } },
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm3', id: 'call_t', content: [{ type: 'text', text: 'started' }], executed: false } },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'background_task')).toEqual([
      expect.objectContaining({ taskId: 'ses_two', status: 'running', callId: 'call_t', title: 'second' }),
    ]);
  });

  it('a sub-agent that ran once and is asked again is running again', async () => {
    const ctx = start(clientWith([
      ...awaitedSubagent('ses_child').slice(0, 5),
      // The same child starts a second execution before its call returns.
      { type: 'session.execution.started', data: { sessionID: 'ses_child' } },
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', content: [{ type: 'text', text: 'started' }], executed: false } },
      { type: 'session.execution.succeeded', data: { sessionID: 'ses_child' } },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'background_task')).toEqual([
      expect.objectContaining({ taskId: 'ses_child', status: 'running' }),
      expect.objectContaining({ taskId: 'ses_child', status: 'completed' }),
    ]);
  });

  it("a failing sub-agent ends its own task, not the session's turn", async () => {
    const ctx = start(clientWith([
      { type: 'session.tool.input.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', name: 'subagent' } },
      { type: 'session.tool.called', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', input: { agent: 'explore', description: 'find things' }, executed: false } },
      { type: 'session.created', data: { sessionID: 'ses_child', parentID: 'ses_1', projectID: 'p', location: { directory: '/tmp' }, slug: 'child', title: 'Child session' } },
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', content: [{ type: 'text', text: 'running' }], executed: false } },
      { type: 'session.execution.failed', data: { sessionID: 'ses_child', error: { type: 'api', message: 'child blew up' } } },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'background_task').at(-1)).toMatchObject({
      taskId: 'ses_child',
      status: 'failed',
    });
    // The sub-agent's failure is not the session's error.
    expect(ctx.entries().filter((e) => e.entryType === 'error')).toEqual([]);
  });
});

describe('OpenCode background shell commands', () => {
  /** The stream for one shell call: the tool's name, its input, and then the
   *  result the server sends. A backgrounded shell's result names the shell
   *  and reports it still running; one that ran inside the call carries its
   *  output and exit code and no shell id. */
  const started = { type: 'session.tool.input.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_sh', name: 'shell' } };
  const called = (input: Record<string, unknown>) => ({ type: 'session.tool.called', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_sh', input, executed: false } });
  const backgrounded = (metadata: Record<string, unknown>) => ({ type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_sh', content: [{ type: 'text', text: 'Command moved to the background.' }], metadata, executed: false } });
  const exited = (id: string, exit: number, status: string) => ({ type: 'shell.exited', data: { id, exit, status } });
  const shellRun = (...tail: V2[]): V2[] => [
    started,
    called({ background: true, command: 'sleep 20; echo done' }),
    backgrounded({ status: 'running', truncated: false, shellID: 'sh_1' }),
    ...tail,
  ];
  const tasks = (ctx: ReturnType<typeof start>) => ctx.entries().filter((e) => e.entryType === 'background_task');
  /** The recording context and session around `client`, ready to be stopped. */
  const running = async (client: OpenCodeClient) => {
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await ctx.waitFor((e) => e.type === 'entries' && e.entries.some((x) => x.entryType === 'background_task' && x.status === 'running'));
    return { ctx, session };
  };

  it('reports a backgrounded command as a task, and its exit as the end', async () => {
    const ctx = start(clientWith(shellRun(exited('sh_1', 0, 'exited'))));
    await ctx.ended();
    expect(tasks(ctx)).toEqual([
      expect.objectContaining({ taskId: 'sh_1', kind: 'shell', title: 'sleep 20; echo done', status: 'running', callId: 'call_sh' }),
      expect.objectContaining({ taskId: 'sh_1', kind: 'shell', status: 'completed' }),
    ]);
  });

  it('a non-zero exit fails the task', async () => {
    const ctx = start(clientWith(shellRun(exited('sh_1', 3, 'exited'))));
    await ctx.ended();
    expect(tasks(ctx).at(-1)).toMatchObject({ taskId: 'sh_1', status: 'failed' });
  });

  it('a shell the server killed is stopped, not failed', async () => {
    const ctx = start(clientWith(shellRun(exited('sh_1', 0, 'killed'))));
    await ctx.ended();
    expect(tasks(ctx).at(-1)).toMatchObject({ taskId: 'sh_1', status: 'stopped' });
  });

  it('ignores an exit for a shell this session did not start', async () => {
    const ctx = start(clientWith(shellRun(exited('sh_other', 0, 'exited'))));
    await ctx.ended();
    // Only the running task: another session's shell exiting is not news here.
    expect(tasks(ctx)).toEqual([expect.objectContaining({ taskId: 'sh_1', status: 'running' })]);
  });

  it('a shell that ran to completion inside the call is not a task', async () => {
    const ctx = start(clientWith([
      started,
      called({ command: 'echo hi' }),
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_sh', content: [{ type: 'text', text: 'hi\n' }], metadata: { status: 'completed', truncated: false, exit: 0 }, executed: false } },
      exited('sh_2', 0, 'exited'),
    ]));
    await ctx.ended();
    expect(tasks(ctx)).toEqual([]);
  });

  it('stops a background shell through the server, and its exit reports stopped', async () => {
    // The stream is gated so the test can stop the shell and only then let
    // the server's exit arrive — what the bridge does when the phone taps Stop.
    let release: () => void = () => {};
    const stopped = new Promise<void>((r) => (release = r));
    async function* stream(): AsyncGenerator<V2> {
      for (const e of shellRun()) yield e;
      await stopped;
      yield exited('sh_1', 0, 'killed');
      await new Promise((r) => setTimeout(r, 20));
    }
    const client = clientWith([], { event: { subscribe: vi.fn(() => stream()) } });
    const { ctx, session } = await running(client);
    await session.stopTask!('sh_1');
    // The delete names the session's own directory: without it the server
    // drops its record but leaves the process running.
    expect(client.shell.remove).toHaveBeenCalledWith({ id: 'sh_1', location: { directory: '/tmp' } });
    release();
    await ctx.waitFor((e) => e.type === 'entries' && e.entries.some((x) => x.entryType === 'background_task' && x.status === 'stopped'));
    expect(tasks(ctx).at(-1)).toMatchObject({ taskId: 'sh_1', status: 'stopped' });
    await ctx.ended();
  });

  it('a shell the server has already forgotten is the outcome that was wanted', async () => {
    const client = clientWith(shellRun());
    asMock(client.shell.remove).mockRejectedValue({ reason: 'UnexpectedStatus', cause: { status: 404 } });
    const { ctx, session } = await running(client);
    await expect(session.stopTask!('sh_1')).resolves.toBeUndefined();
    // No exit will come for it, so the stop itself reports the task stopped.
    expect(tasks(ctx).at(-1)).toMatchObject({ taskId: 'sh_1', status: 'stopped' });
    await session.end();
  });

  it('a stop that really failed is reported', async () => {
    const client = clientWith(shellRun());
    asMock(client.shell.remove).mockRejectedValue({ name: 'ClientError', message: 'boom' });
    const { session } = await running(client);
    await expect(session.stopTask!('sh_1')).rejects.toThrow(/could not stop the task: boom/);
    await session.end();
  });

  it('an id that is no task at all is refused', async () => {
    const client = clientWith([]);
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await expect(session.stopTask!('sh_nope')).rejects.toThrow(/No such task/);
    await session.end();
  });

  it('a sub-agent task the server has forgotten is stopped all the same', async () => {
    // The call returned while the child still works, so it is a task; by the
    // time the phone taps Stop, the server no longer knows that session.
    const client = clientWith([
      { type: 'session.tool.input.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', name: 'subagent' } },
      { type: 'session.tool.called', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', input: { agent: 'general', description: 'list files' }, executed: false } },
      { type: 'session.created', data: { sessionID: 'ses_child', parentID: 'ses_1', projectID: 'p', location: { directory: '/tmp' }, slug: 'child', title: 'Child session' } },
      { type: 'session.tool.success', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', content: [{ type: 'text', text: 'started' }], executed: false } },
    ]);
    // The client names a declared not-found error after the server's own tag,
    // the shape deleteConversation's SessionNotFoundError already arrives in.
    asMock(client.session.interrupt).mockRejectedValue({ name: 'SessionNotFoundError', message: 'gone' });
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await ctx.waitFor((e) => e.type === 'entries' && e.entries.some((x) => x.entryType === 'background_task'));
    await expect(session.stopTask!('ses_child')).resolves.toBeUndefined();
    await session.end();
  });
});

describe('OpenCode usage', () => {
  it("is the session's cost, none for a free session", async () => {
    const client = clientWith([]);
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    asMock(client.session.get).mockResolvedValue({ id: 'ses_1', cost: 0.0371 });
    expect(await session.getUsage!()).toMatchObject({ available: true, windows: [], sessionCostUsd: 0.0371 });
    asMock(client.session.get).mockResolvedValue({ id: 'ses_1', cost: 0 });
    expect(await session.getUsage!()).not.toHaveProperty('sessionCostUsd');
    expect(OpenCodeDriver.withClient(client).info().supports?.usage).toBe(true);
    await session.end();
  });

  const tokens = { input: 500, output: 100, reasoning: 0, cache: { read: 400, write: 0 } };
  const modelsWith = (limit: number) => ({
    model: {
      default: vi.fn(async () => ({ location: { directory: '/tmp' }, data: null })),
      list: vi.fn(async () => ({
        location: { directory: '/tmp' },
        data: [{ id: 'm1', modelID: 'm1', providerID: 'zen', name: 'M1', enabled: true, status: 'active', cost: [], variants: [], limit: { context: limit, output: 100 } }],
      })),
    },
  });

  it('reports how full the context is, over the window of the model that ran the step', async () => {
    const ctx = start(clientWith([
      { type: 'session.step.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', agent: 'build', model: { providerID: 'zen', id: 'm1' }, started: 0 } },
      { type: 'session.step.ended', data: { sessionID: 'ses_1', assistantMessageID: 'm1', finish: 'stop', cost: 0, tokens } },
    ], modelsWith(1_000)));
    await ctx.ended();
    // Everything the step read and wrote: 500 + 100 + 0 + 400 + 0.
    expect(ctx.events.find((e) => e.type === 'info' && 'contextPercentage' in e)).toMatchObject({
      type: 'info',
      contextPercentage: 100,
      contextWindow: 1_000,
    });
  });

  it('says nothing for a model whose provider declares no window', async () => {
    const ctx = start(clientWith([
      { type: 'session.step.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', agent: 'build', model: { providerID: 'zen', id: 'm1' }, started: 0 } },
      { type: 'session.step.ended', data: { sessionID: 'ses_1', assistantMessageID: 'm1', finish: 'stop', cost: 0, tokens } },
    ], modelsWith(0)));
    await ctx.ended();
    expect(ctx.events.filter((e) => e.type === 'info' && 'contextPercentage' in e)).toEqual([]);
  });

  it('carries the context into the usage it reports', async () => {
    const client = clientWith([
      { type: 'session.step.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', agent: 'build', model: { providerID: 'zen', id: 'm1' }, started: 0 } },
      { type: 'session.step.ended', data: { sessionID: 'ses_1', assistantMessageID: 'm1', finish: 'stop', cost: 0.02, tokens } },
    ], modelsWith(1_000));
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await ctx.waitFor((e) => e.type === 'info' && 'contextPercentage' in e);
    asMock(client.session.get).mockResolvedValue({ id: 'ses_1', cost: 0.02 });
    const usage = await session.getUsage!();
    expect(usage?.context?.usedTokens).toBe(1_000);
    expect(usage?.context?.windowTokens).toBe(1_000);
    await session.end();
  });

  it('measures the step, not the session totals the server reports beside it', async () => {
    // `session.usage.updated` carries the session's running totals — every
    // step, title and compaction it has ever paid for — and arrives right
    // after each step's own counters. Measuring the context from those pins
    // the meter at 100 % on a session whose context is barely used, and the
    // model keeps working, which is what the phone must never be told.
    const step = { input: 200, output: 50, reasoning: 0, cache: { read: 300, write: 0 } };
    const sessionTotals = { input: 9_000, output: 2_000, reasoning: 500, cache: { read: 12_000, write: 0 } };
    const client = clientWith([
      { type: 'session.step.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', agent: 'build', model: { providerID: 'zen', id: 'm1' }, started: 0 } },
      { type: 'session.step.ended', data: { sessionID: 'ses_1', assistantMessageID: 'm1', finish: 'stop', cost: 0, tokens: step } },
      { type: 'session.usage.updated', data: { sessionID: 'ses_1', cost: 0.5, tokens: sessionTotals } },
    ], modelsWith(1_000));
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await ctx.waitFor((e) => e.type === 'info' && 'contextPercentage' in e);
    // The step's own counters: 200 + 50 + 0 + 300 + 0.
    expect(ctx.events.filter((e) => e.type === 'info' && 'contextPercentage' in e)).toEqual([
      { type: 'info', contextPercentage: 55, contextWindow: 1_000 },
    ]);
    asMock(client.session.get).mockResolvedValue({ id: 'ses_1', cost: 0.5 });
    const usage = await session.getUsage!();
    expect(usage?.context?.usedTokens).toBe(550);
    await session.end();
  });

  it('a sub-agent step does not move the context meter', async () => {
    // A child session's step counters are its own; the meter measures this
    // session, and a sub-agent's step must not stand in for it.
    const client = clientWith([
      { type: 'session.tool.input.started', data: { sessionID: 'ses_1', id: 'call_1', name: 'subagent' } },
      { type: 'session.tool.called', data: { sessionID: 'ses_1', id: 'call_1', input: { prompt: 'look around', agent: 'explore' } } },
      { type: 'session.created', data: { sessionID: 'ses_child', parentID: 'ses_1', title: 'Child session' } },
      { type: 'session.step.started', data: { sessionID: 'ses_child', assistantMessageID: 'm2', agent: 'explore', model: { providerID: 'zen', id: 'm1' }, started: 0 } },
      { type: 'session.step.ended', data: { sessionID: 'ses_child', assistantMessageID: 'm2', finish: 'stop', cost: 0, tokens: { input: 900, output: 100, reasoning: 0, cache: { read: 900, write: 0 } } } },
    ], modelsWith(1_000));
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await ctx.ended();
    expect(ctx.events.filter((e) => e.type === 'info' && 'contextPercentage' in e)).toEqual([]);
    asMock(client.session.get).mockResolvedValue({ id: 'ses_1', cost: 0 });
    expect((await session.getUsage!())?.context).toBeUndefined();
  });
});

describe('OpenCode compaction', () => {
  const stepStarted = { type: 'session.step.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', agent: 'build', model: { providerID: 'zen', id: 'm1' }, started: 0 } };

  it('says an automatic compaction happened, and that it made room', async () => {
    // Nothing else would tell the phone: the transcript keeps the turns the
    // summary replaced, and the context meter simply drops at the next step.
    const ctx = start(clientWith([
      stepStarted,
      { type: 'session.compaction.started', data: { sessionID: 'ses_1', reason: 'auto' } },
      { type: 'session.compaction.delta', data: { sessionID: 'ses_1', text: '## Objective' } },
      { type: 'session.compaction.ended', data: { sessionID: 'ses_1', reason: 'auto', model: { providerID: 'zen', id: 'm1' }, text: '## Objective\n- x', cost: 0 } },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'status').map((e) => (e as { text: string }).text)).toEqual([
      'OpenCode is compacting the conversation to make room in the context.',
      'Compacted the conversation to make room: OpenCode continues from a summary of it.',
    ]);
  });

  it('says a compaction the user asked for by name only once it is done', async () => {
    // The `/compact` built-in already put its own line in the transcript; the
    // driver adds the outcome, which is the part the built-in cannot know.
    const ctx = start(clientWith([
      stepStarted,
      { type: 'session.compaction.started', data: { sessionID: 'ses_1', reason: 'manual', inputID: 'msg_9' } },
      { type: 'session.compaction.ended', data: { sessionID: 'ses_1', reason: 'manual', model: { providerID: 'zen', id: 'm1' }, text: '## Objective\n- x', cost: 0 } },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'status').map((e) => (e as { text: string }).text)).toEqual([
      'Compacted the conversation: OpenCode continues from a summary of it.',
    ]);
  });

  it('reports a compaction that failed', async () => {
    const ctx = start(clientWith([
      stepStarted,
      {
        type: 'session.compaction.failed',
        data: { sessionID: 'ses_1', reason: 'manual', inputID: 'msg_9', error: { type: 'compaction.failed', message: 'Nothing to compact yet' } },
      },
    ]));
    await ctx.ended();
    expect(ctx.entries().filter((e) => e.entryType === 'error').map((e) => (e as { text: string }).text)).toEqual([
      'OpenCode could not compact the conversation: Nothing to compact yet',
    ]);
  });
});

describe('OpenCode conversation delete', () => {
  it('deletes the session on the server', async () => {
    const client = clientWith([]);
    await OpenCodeDriver.withClient(client).deleteConversation('ses_1', '/w');
    expect(client.session.remove).toHaveBeenCalledWith({ sessionID: 'ses_1' });
  });

  it('a session the server no longer knows is already deleted; another error is not', async () => {
    const gone = clientWith([]);
    asMock(gone.session.remove).mockRejectedValue({ name: 'SessionNotFoundError', message: 'gone' });
    await expect(OpenCodeDriver.withClient(gone).deleteConversation('ses_1', '/w')).resolves.toBeUndefined();

    const failed = clientWith([]);
    asMock(failed.session.remove).mockRejectedValue({ name: 'InvalidRequestError', message: 'nope' });
    await expect(OpenCodeDriver.withClient(failed).deleteConversation('ses_1', '/w')).rejects.toThrow(/could not delete session ses_1/);
  });
});

describe('OpenCode modes, models and effort', () => {
  const over = {
    model: {
      default: vi.fn(async () => ({ location: { directory: '/tmp' }, data: null })),
      list: vi.fn(async () => ({
        location: { directory: '/tmp' },
        data: [
          { id: 'm', modelID: 'm', providerID: 'ccr', name: 'M', enabled: true, status: 'active', cost: [], variants: [{ id: 'low' }, { id: 'high' }], limit: { context: 1000, output: 100 } },
        ],
      })),
    },
  };

  it('switches the session model, carrying the reasoning variant', async () => {
    const client = clientWith([], over);
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await session.setOption!('model', 'ccr/m');
    expect(client.session.switchModel).toHaveBeenCalledWith({ sessionID: 'ses_1', model: { providerID: 'ccr', id: 'm' } });
    await session.setOption!('effort', 'high');
    expect(client.session.switchModel).toHaveBeenLastCalledWith({ sessionID: 'ses_1', model: { providerID: 'ccr', id: 'm', variant: 'high' } });
    await session.end();
  });

  it('switches the session agent and its permission ruleset with the mode', async () => {
    const client = clientWith([]);
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    // Before the first prompt, the build agent's own rules follow the catch-all.
    expect(client.session.update).toHaveBeenLastCalledWith({
      sessionID: 'ses_1',
      permissions: [
        { action: '*', resource: '*', effect: 'ask' },
        { action: '*', resource: '*', effect: 'ask' },
        { action: 'read', resource: '*.env', effect: 'ask' },
      ],
    });
    await session.setOption!('mode', 'plan');
    expect(client.session.switchAgent).toHaveBeenCalledWith({ sessionID: 'ses_1', agent: 'plan' });
    expect(client.agent.get).toHaveBeenLastCalledWith({ agentID: 'plan', location: { directory: '/tmp' } });
    // The plan agent still may not edit, except its own plan files (which ask).
    expect(client.session.update).toHaveBeenLastCalledWith({
      sessionID: 'ses_1',
      permissions: [
        { action: '*', resource: '*', effect: 'ask' },
        { action: '*', resource: '*', effect: 'ask' },
        { action: 'edit', resource: '*', effect: 'deny' },
        { action: 'edit', resource: '/plans/*', effect: 'ask' },
      ],
    });
    await session.setOption!('mode', 'default');
    expect(client.session.update).toHaveBeenLastCalledWith({
      sessionID: 'ses_1',
      permissions: [
        { action: '*', resource: '*', effect: 'allow' },
        { action: '*', resource: '*', effect: 'allow' },
        { action: 'read', resource: '*.env', effect: 'allow' },
      ],
    });
    await session.end();
  });

  it('ends on the last of two overlapping mode switches, never a mix of both', async () => {
    // The plan agent's rules come back late: unqueued, its update would land
    // after the second switch's and leave plan's rules on the build agent.
    const client = clientWith([]);
    const get = asMock(client.agent.get);
    const plain = get.getMockImplementation()!;
    get.mockImplementation(async (input: { agentID: string }) => {
      if (input.agentID === 'plan') await new Promise((r) => setTimeout(r, 30));
      return plain(input);
    });
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await Promise.all([session.setOption!('mode', 'plan'), session.setOption!('mode', 'default')]);
    expect(client.session.switchAgent).toHaveBeenLastCalledWith({ sessionID: 'ses_1', agent: 'build' });
    expect(client.session.update).toHaveBeenLastCalledWith({
      sessionID: 'ses_1',
      permissions: [
        { action: '*', resource: '*', effect: 'allow' },
        { action: '*', resource: '*', effect: 'allow' },
        { action: 'read', resource: '*.env', effect: 'allow' },
      ],
    });
    await session.end();
  });

  it('says so when the session\'s rules cannot be set', async () => {
    const client = clientWith([]);
    asMock(client.session.update).mockRejectedValue(new Error('boom'));
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    expect(ctx.logs.some((l) => l.includes("could not set the session's permissions"))).toBe(true);
    await session.end();
  });

  it('keeps the mode\'s catch-all alone when the agent cannot be read', async () => {
    const client = clientWith([], { agent: { get: vi.fn(async () => { throw new Error('AgentNotFoundError'); }) } });
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp', mode: 'plan' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    expect(client.session.update).toHaveBeenLastCalledWith({ sessionID: 'ses_1', permissions: [{ action: '*', resource: '*', effect: 'ask' }] });
    expect(ctx.logs.some((l) => l.includes("could not read agent plan's permissions"))).toBe(true);
    await session.end();
  });

  it('waits for the agent of a directory OpenCode has only just booted', async () => {
    // Verified against 2.1.4: right after a session is created in a new
    // directory, agent.get answers AgentNotFoundError for a moment, even for
    // the built-in agents. Reading then would drop the plan agent's edit deny.
    const client = clientWith([]);
    const get = asMock(client.agent.get);
    const plain = get.getMockImplementation()!;
    let calls = 0;
    get.mockImplementation(async (input: { agentID: string }) => {
      if (calls++ < 2) throw Object.assign(new Error('Agent not found: plan'), { name: 'AgentNotFoundError' });
      return plain(input);
    });
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp', mode: 'plan' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    expect(client.session.update).toHaveBeenLastCalledWith({
      sessionID: 'ses_1',
      permissions: expect.arrayContaining([{ action: 'edit', resource: '*', effect: 'deny' }]),
    });
    expect(ctx.logs.some((l) => l.includes('could not read agent'))).toBe(false);
    await session.end();
  });

  it('refuses a mode, a model and an effort the model does not offer', async () => {
    const client = clientWith([], over);
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await expect(session.setOption!('mode', 'nonsense')).rejects.toThrow(/no mode 'nonsense'/);
    await expect(session.setOption!('model', 'nope')).rejects.toThrow(/not an OpenCode provider\/model id/);
    await expect(session.setOption!('effort', 'nope')).rejects.toThrow(/reasoning level/);
    await session.end();
  });
});

describe('OpenCode personas', () => {
  const notices = (ctx: ReturnType<typeof start>) =>
    ctx.entries().filter((e) => e.entryType === 'notice').map((e) => (e as { text: string }).text);
  /** The persona the last `info` said the session runs as. */
  const infoPersona = (ctx: ReturnType<typeof start>) => {
    for (const e of [...ctx.events].reverse()) if ('persona' in e) return e.persona;
    return undefined;
  };

  it('lists the agents a session can run as, build first', async () => {
    const client = clientWith([]);
    const personas = await OpenCodeDriver.withClient(client).listPersonas!();
    expect(personas.map((p) => p.id)).toEqual(['build', 'review']);
    expect(personas[1]).toMatchObject({ label: 'review', description: 'Reviews code', color: '#E5C07B' });
    // `agent.list` alone does not boot the server's own directory, so the
    // location is asked for first.
    expect(client.location.get).toHaveBeenCalled();
  });

  it("a session lists the personas of its own directory", async () => {
    const client = clientWith([]);
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    expect((await session.listPersonas!()).map((p) => p.id)).toEqual(['build', 'review']);
    expect(client.agent.list).toHaveBeenCalledWith({ location: { directory: '/tmp' } });
    await session.end();
  });

  it("waits a moment for a directory's own agents to load", async () => {
    let calls = 0;
    const client = clientWith([], { agent: agentApi(() => (calls++ === 0 ? BUILTIN_AGENTS : ALL_AGENTS)) });
    const personas = await OpenCodeDriver.withClient(client).listPersonas!();
    expect(personas.map((p) => p.id)).toEqual(['build', 'review']);
    expect(calls).toBeGreaterThan(1);
  });

  it('starts as the persona the phone named', async () => {
    const client = clientWith([]);
    const ctx = start(client, { persona: 'review' });
    await ctx.ended();
    expect(client.session.switchAgent).toHaveBeenCalledWith({ sessionID: 'ses_1', agent: 'review' });
    // The rules are stated for the agent actually running, before any prompt.
    expect(client.session.update).toHaveBeenLastCalledWith({
      sessionID: 'ses_1',
      permissions: [{ action: '*', resource: '*', effect: 'ask' }],
    });
    expect(infoPersona(ctx)).toBe('review');
  });

  it('says so and runs as Build when the named persona does not exist here', async () => {
    const client = clientWith([]);
    const ctx = start(client, { persona: 'gone' });
    await ctx.ended();
    expect(notices(ctx)).toEqual(["OpenCode has no agent 'gone' here, so this session runs as Build."]);
    expect(infoPersona(ctx)).toBe('build');
    expect(client.session.switchAgent).not.toHaveBeenCalled();
  });

  it('resumes as the agent OpenCode recorded for the session', async () => {
    const client = clientWith([]);
    asMock(client.session.get).mockResolvedValue({ id: 'ses_1', agent: 'review', title: 'T' });
    const ctx = start(client, { resume: 'ses_1' });
    await ctx.ended();
    expect(infoPersona(ctx)).toBe('review');
    expect(client.session.switchAgent).not.toHaveBeenCalled();
  });

  it("moves a resumed session off a persona whose file has gone, so its next turn runs", async () => {
    // OpenCode still records `gone` on the session; left there, the next
    // turn fails with "Agent not found" while the phone shows Build.
    const client = clientWith([]);
    asMock(client.session.get).mockResolvedValue({ id: 'ses_1', agent: 'gone', title: 'T' });
    const ctx = start(client, { resume: 'ses_1', persona: 'gone' });
    await ctx.ended();
    expect(notices(ctx)).toEqual(["OpenCode has no agent 'gone' here, so this session runs as Build."]);
    expect(infoPersona(ctx)).toBe('build');
    expect(client.session.switchAgent).toHaveBeenCalledWith({ sessionID: 'ses_1', agent: 'build' });
  });

  it('switches the persona, and refuses one OpenCode does not have here', async () => {
    const client = clientWith([]);
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    await session.setOption!('persona', 'review');
    expect(client.session.switchAgent).toHaveBeenLastCalledWith({ sessionID: 'ses_1', agent: 'review' });
    expect(client.session.update).toHaveBeenLastCalledWith({
      sessionID: 'ses_1',
      permissions: [{ action: '*', resource: '*', effect: 'ask' }],
    });
    await expect(session.setOption!('persona', 'nope')).rejects.toThrow(/has no agent 'nope' here/);
    await session.end();
  });

  it('keeps the persona while Plan mode runs its own agent, and uses it after', async () => {
    const client = clientWith([]);
    const ctx = recordingContext();
    const session = OpenCodeDriver.withClient(client).startSession({ sessionId: 's1', agent: 'opencode', cwd: '/tmp', mode: 'plan', persona: 'review' }, ctx);
    await ctx.waitFor((e) => e.type === 'ready');
    // Created on the plan agent: the persona is kept for a real mode.
    expect(client.session.switchAgent).not.toHaveBeenCalled();
    expect(client.agent.get).toHaveBeenLastCalledWith({ agentID: 'plan', location: { directory: '/tmp' } });
    expect(infoPersona(ctx)).toBe('review');
    await session.setOption!('mode', 'ask');
    expect(client.session.switchAgent).toHaveBeenLastCalledWith({ sessionID: 'ses_1', agent: 'review' });
    await session.end();
  });

  it("falls back to Build when the persona's agent file is removed", async () => {
    // The stream is gated so the removal arrives while the session runs.
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    async function* stream(): AsyncGenerator<V2> {
      await gate;
      // The directory is spelled with a trailing slash: still this session's.
      yield { type: 'agent.updated', location: { directory: '/tmp/' }, data: {} };
      await new Promise((r) => setTimeout(r, 50));
    }
    const client = clientWith([], { event: { subscribe: vi.fn(() => stream()) } });
    const ctx = start(client, { persona: 'review' });
    await ctx.waitFor((e) => e.type === 'ready');
    expect(infoPersona(ctx)).toBe('review');

    const get = asMock(client.agent.get);
    const plain = get.getMockImplementation()!;
    get.mockImplementation(async (input: { agentID: string }) => {
      if (input.agentID === 'review') throw Object.assign(new Error('gone'), { name: 'AgentNotFoundError' });
      return plain(input);
    });
    release();
    // The session ends once the stream closes, by which time the queued
    // switch has been applied.
    await ctx.ended();
    expect(notices(ctx)).toEqual(["OpenCode's agent 'review' was removed, so this session runs as Build."]);
    expect(infoPersona(ctx)).toBe('build');
    // The rules of the agent now running are restated through the queue.
    expect(client.session.switchAgent).toHaveBeenLastCalledWith({ sessionID: 'ses_1', agent: 'build' });
  });

  it("ignores an agent change in another directory", async () => {
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    async function* stream(): AsyncGenerator<V2> {
      await gate;
      yield { type: 'agent.updated', location: { directory: '/elsewhere' }, data: {} };
      await new Promise((r) => setTimeout(r, 50));
    }
    const client = clientWith([], { event: { subscribe: vi.fn(() => stream()) } });
    const ctx = start(client, { persona: 'review' });
    await ctx.waitFor((e) => e.type === 'ready');
    const before = asMock(client.session.update).mock.calls.length;
    release();
    await ctx.ended();
    expect(ctx.events.filter((e) => 'persona' in e)).toHaveLength(1);
    expect(asMock(client.session.update).mock.calls.length).toBe(before);
  });
});

describe('the pure helpers', () => {
  it('reads a model id into provider and model halves', () => {
    expect(pickDefaultModel(undefined, [])).toBeUndefined();
    expect(reasoningLevels([{ id: 'low' }, { id: 'high' }]).map((l) => l.id)).toEqual(['default', 'low', 'high']);
    expect(reasoningLevels([])).toEqual([]);
  });
  it('breaks a context window into what it holds', () => {
    const window = openCodeContext({ input: 100, output: 50, reasoning: 25, cache: { read: 1000, write: 5 } }, 10_000);
    expect(window?.usedTokens).toBe(1180);
    expect(window?.categories?.at(-1)).toEqual({ name: 'Free space', tokens: 8_820, kind: 'free' });
    expect(openCodeContext({ input: 1, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, undefined)).toBeUndefined();
  });

  it('reads a question into the wire shape, and the answers back into the form\'s own', () => {
    const fields = [{ key: 'q0', type: 'string', title: 'Which?', options: [{ value: 'a', label: 'A' }], custom: true }];
    expect(toQuestionSpecs(fields)).toEqual([{ question: 'Which?', options: [{ label: 'A' }] }]);
    expect(toFormAnswer(fields, [{ type: 'selected', labels: ['A'] }])).toEqual({ q0: 'A' });
    expect(toFormAnswer(fields, [{ type: 'text', text: 'mine' }])).toEqual({ q0: 'mine' });
    const multi = [{ key: 'q1', type: 'multiselect', title: 'Which ones?', options: [] }];
    expect(toQuestionSpecs(multi)[0]!.multiSelect).toBe(true);
    expect(toFormAnswer(multi, [{ type: 'selected', labels: ['A', 'B'] }])).toEqual({ q1: ['A', 'B'] });
  });
});

describe('OpenCode live reply text', () => {
  // Longer than one coalescing interval, so a held part would have been sent.
  const pastOneTick = () => new Promise((resolve) => setTimeout(resolve, PARTIAL_INTERVAL_MS + 150));
  const executionStarted = { type: 'session.execution.started', data: { sessionID: 'ses_1' } };
  const stepStarted = { type: 'session.step.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', agent: 'build', model: { providerID: 'opencode', id: 'exo-free' }, started: 0 } };

  /** A client whose stream yields `before`, waits for the returned release,
   *  then yields `after` — so a test can hold a turn open across a tick. */
  function gatedClient(before: V2[], after: V2[]): { client: OpenCodeClient; release: () => void } {
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    async function* stream(): AsyncGenerator<V2> {
      for (const e of before) yield e;
      await gate;
      for (const e of after) yield e;
    }
    const client = clientWith([], { event: { subscribe: vi.fn(() => stream()) } });
    return { client, release };
  }

  it('coalesces reply deltas into partials, and the completed text names its part', async () => {
    const { client, release } = gatedClient(
      [
        executionStarted,
        stepStarted,
        { type: 'session.text.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', ordinal: 0 } },
        { type: 'session.text.delta', data: { sessionID: 'ses_1', assistantMessageID: 'm1', ordinal: 0, delta: 'Hel' } },
        { type: 'session.text.delta', data: { sessionID: 'ses_1', assistantMessageID: 'm1', ordinal: 0, delta: 'lo' } },
      ],
      [
        { type: 'session.text.ended', data: { sessionID: 'ses_1', assistantMessageID: 'm1', ordinal: 0, text: 'Hello' } },
        { type: 'session.idle', data: { sessionID: 'ses_1' } },
      ],
    );
    const ctx = start(client);
    await ctx.waitFor((e) => e.type === 'partial');
    // One event for the tick's whole text, not one per delta.
    expect(ctx.events.filter((e) => e.type === 'partial')).toEqual([
      { type: 'partial', key: 'm1:0', entryType: 'text', offset: 0, text: 'Hello' },
    ]);

    release();
    await ctx.waitFor((e) => e.type === 'entries' && e.entries.some((x) => x.entryType === 'text'));
    expect(ctx.entries().find((e) => e.entryType === 'text')).toMatchObject({ text: 'Hello', part: 'm1:0' });
  });

  it('streams no reasoning and no sub-agent text', async () => {
    const { client, release } = gatedClient(
      [
        executionStarted,
        stepStarted,
        { type: 'session.reasoning.delta', data: { sessionID: 'ses_1', assistantMessageID: 'm1', ordinal: 0, delta: 'hmm' } },
        { type: 'session.tool.input.started', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', name: 'subagent' } },
        { type: 'session.tool.called', data: { sessionID: 'ses_1', assistantMessageID: 'm1', id: 'call_s', input: { agent: 'explore', description: 'find things' }, executed: false } },
        { type: 'session.created', data: { sessionID: 'ses_child', parentID: 'ses_1', projectID: 'p', location: { directory: '/tmp' }, slug: 'child', title: 'Child session' } },
        { type: 'session.text.delta', data: { sessionID: 'ses_child', assistantMessageID: 'm2', ordinal: 0, delta: 'inner' } },
      ],
      [{ type: 'session.idle', data: { sessionID: 'ses_1' } }],
    );
    const ctx = start(client);
    await ctx.waitFor((e) => e.type === 'ready');
    // A tick passes with the turn still open: a streamed part would be sent.
    await pastOneTick();
    expect(ctx.events.filter((e) => e.type === 'partial')).toEqual([]);
    release();
    await ctx.ended();
  });

  it('drops reply text a turn end caught before its interval elapsed', async () => {
    const { client, release } = gatedClient(
      [
        executionStarted,
        stepStarted,
        { type: 'session.text.delta', data: { sessionID: 'ses_1', assistantMessageID: 'm1', ordinal: 0, delta: 'late' } },
      ],
      [{ type: 'session.idle', data: { sessionID: 'ses_1' } }],
    );
    const ctx = start(client);
    await ctx.waitFor((e) => e.type === 'ready');
    // The delta is held, then the turn ends before the interval elapses.
    await new Promise((resolve) => setTimeout(resolve, 80));
    release();
    await ctx.waitFor((e) => e.type === 'turn' && e.state === 'idle');
    await pastOneTick();
    expect(ctx.events.filter((e) => e.type === 'partial')).toEqual([]);
  });
});

describe('the OpenCode version', () => {
  const statuses = (ctx: ReturnType<typeof start>) =>
    ctx.entries().filter((e) => e.entryType === 'status').map((e) => (e as { text: string }).text);

  it("is the server's own, for the catalog", async () => {
    const client = clientWith([], { server: { info: vi.fn(async () => ({ version: '2.0.28' })) } });
    const driver = await OpenCodeDriver.create({ serverUrl: 'http://127.0.0.1:4100', log: () => {}, connect: () => client });
    expect(await driver.version()).toBe('2.0.28');
  });

  it('is undefined when the server cannot say', async () => {
    const client = clientWith([], { server: { info: vi.fn(async () => { throw new Error('down'); }) } });
    const driver = await OpenCodeDriver.create({ serverUrl: 'http://127.0.0.1:4100', log: () => {}, connect: () => client });
    expect(await driver.version()).toBeUndefined();
  });

  it('starts no server to read it', async () => {
    vi.stubEnv('XDG_DATA_HOME', mkdtempSync(path.join(tmpdir(), 'oc-data-')));
    const startServer = vi.fn(async () => {
      throw new Error('port taken');
    });
    const driver = await OpenCodeDriver.create({ autoStart: true, binaryPath: process.execPath, log: () => {}, startServer });
    expect(startServer).toHaveBeenCalledTimes(1);
    expect(await driver.version()).toBeUndefined();
    expect(startServer).toHaveBeenCalledTimes(1);
    vi.unstubAllEnvs();
  });

  it('is not announced by a new session', async () => {
    const client = clientWith(turn('hi'), { server: { info: vi.fn(async () => ({ version: '2.0.28' })) } });
    const ctx = start(client);
    await ctx.ended();
    expect(statuses(ctx)).toEqual([]);
  });
});

describe('an OpenCode server it starts', () => {
  /** A server that answers from its built-in snapshot until it has fetched
   *  models.dev, as 2.0.28 does on a first start: the snapshot defaults to a
   *  retired model, and the fetch begins only once something asks for the
   *  models. Its data directory already holding the database makes it a
   *  later start. */
  function startedServer(events: (state: { asked: boolean }, refresh: () => void) => AsyncGenerator<V2>, { started = false } = {}) {
    const dataHome = mkdtempSync(path.join(tmpdir(), 'oc-data-'));
    if (started) {
      mkdirSync(path.join(dataHome, 'opencode'));
      writeFileSync(path.join(dataHome, 'opencode', 'opencode.db'), '');
    }
    vi.stubEnv('XDG_DATA_HOME', dataHome);
    let refreshed = false;
    const state = { asked: false };
    const model = (modelID: string) => ({ providerID: 'opencode', modelID, name: modelID, enabled: true, status: 'active' });
    const client = fakeOpenCode({
      holdStream: true,
      over: {
        event: { subscribe: vi.fn(() => events(state, () => void (refreshed = true))) },
        model: {
          list: async () => {
            state.asked = true;
            return { data: refreshed ? [model('cat-jam-free')] : [model('exo-free')] };
          },
          default: async () => ({ data: { providerID: 'opencode', modelID: refreshed ? 'cat-jam-free' : 'exo-free' } }),
        },
      },
    }).client;
    const create = (modelsRefreshWaitMs?: number) =>
      OpenCodeDriver.create({
        autoStart: true,
        // Any file stands in for the executable: the start is faked.
        binaryPath: process.execPath,
        log: () => {},
        catalogWaitMs: 0,
        startServer: async () => ({ url: 'http://127.0.0.1:4100', pid: 1, exited: new Promise(() => {}), close: async () => {} }),
        connect: () => client,
        ...(modelsRefreshWaitMs !== undefined ? { modelsRefreshWaitMs } : {}),
      });
    return { client, create };
  }
  const silent = async function* (): AsyncGenerator<V2> {
    await new Promise(() => {});
  };

  afterEach(() => {
    vi.unstubAllEnvs();
  });

  it('is used, on a first start, once it has refreshed its models — not from its built-in snapshot', async () => {
    const { create } = startedServer(async function* (state, refresh) {
      while (!state.asked) await new Promise((r) => setTimeout(r, 5));
      yield { type: 'model.updated', data: {} };
      await new Promise((r) => setTimeout(r, 30));
      refresh();
      yield { type: 'models-dev.refreshed', data: {} };
      await new Promise(() => {});
    });
    const catalog = await (await create()).listModels();
    expect(catalog.defaultModel).toBe('opencode/cat-jam-free');
    expect(catalog.models.map((m) => m.id)).toEqual(['opencode/cat-jam-free']);
  });

  it('is used with its snapshot when a first start never says it refreshed (models.dev unreachable)', async () => {
    const { create } = startedServer(silent);
    const started = Date.now();
    const catalog = await (await create(50)).listModels();
    expect(Date.now() - started).toBeGreaterThanOrEqual(45);
    expect(catalog.defaultModel).toBe('opencode/exo-free');
  });

  it('is not waited for on a later start, which loads the list it kept', async () => {
    const { client, create } = startedServer(silent, { started: true });
    await create();
    expect(asMock(client.event.subscribe)).not.toHaveBeenCalled();
  });

  it('is not waited for when the models fetch is switched off', async () => {
    vi.stubEnv('OPENCODE_DISABLE_MODELS_FETCH', '1');
    const { client, create } = startedServer(silent);
    await create();
    expect(asMock(client.event.subscribe)).not.toHaveBeenCalled();
  });

});

describe('an OpenCode server started for the first time that cannot be asked', () => {
  afterEach(() => {
    vi.unstubAllEnvs();
  });

  it('is used at once, without an unhandled failure', async () => {
    vi.stubEnv('XDG_DATA_HOME', mkdtempSync(path.join(tmpdir(), 'oc-data-')));
    // No usable catalog and no models at all: both throw when touched.
    const driver = await OpenCodeDriver.create({
      autoStart: true,
      binaryPath: process.execPath,
      log: () => {},
      modelsRefreshWaitMs: 0,
      startServer: async () => ({ url: 'http://127.0.0.1:4100', pid: 1, exited: new Promise(() => {}), close: async () => {} }),
      connect: () =>
        fakeOpenCode({
          holdStream: true,
          over: {
            provider: { list: async () => { throw new Error('no catalog'); } },
            model: {
              list: async () => { throw new Error('no models'); },
              default: async () => { throw new Error('no default'); },
            },
          },
        }).client,
    });
    expect((await driver.listModels()).models).toEqual([]);
  });
});
