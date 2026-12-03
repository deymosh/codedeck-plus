import { describe, expect, it } from 'vitest';
import { Serial } from '../serial';

/** A promise whose settling the test decides, so nothing depends on timing. */
function deferred<T>(): { promise: Promise<T>; resolve: (value: T) => void; reject: (reason: unknown) => void } {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe('Serial', () => {
  it('starts each piece only after the previous one settled, in call order', async () => {
    const serial = new Serial();
    const events: string[] = [];
    const firstGate = deferred<boolean>();
    const secondStarted = deferred<boolean>();

    const first = serial.run(async () => {
      events.push('first started');
      await firstGate.promise;
      events.push('first finished');
    });
    const second = serial.run(async () => {
      events.push('second started');
      secondStarted.resolve(true);
    });

    // The first piece has started; the second is still waiting for it.
    await Promise.resolve();
    expect(events).toEqual(['first started']);

    firstGate.resolve(true);
    await secondStarted.promise;
    expect(events).toEqual(['first started', 'first finished', 'second started']);

    await Promise.all([first, second]);
  });

  it('lets a failure reach its caller without stopping the next piece', async () => {
    const serial = new Serial();
    const events: string[] = [];
    const gate = deferred<boolean>();
    const failure = new Error('that piece failed');

    const first = serial.run(async () => {
      events.push('first started');
      await gate.promise;
      events.push('first failed');
      throw failure;
    });
    const second = serial.run(async () => {
      events.push('second ran');
      return 'second result';
    });

    gate.resolve(true);
    await expect(first).rejects.toBe(failure);
    await expect(second).resolves.toBe('second result');
    expect(events).toEqual(['first started', 'first failed', 'second ran']);
  });
});
