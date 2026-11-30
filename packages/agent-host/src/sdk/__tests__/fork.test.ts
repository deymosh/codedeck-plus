import { describe, expect, it } from 'vitest';
import { findForkPrompt, isForkPrompt } from '../fork';

const META = '\n\n<!-- emit-session-meta: In your response, include exactly one HTML comment -->';

describe('the prompt a fork cuts at', () => {
  it('is the typed text, or the typed text with the bridge’s request after it', () => {
    expect(isForkPrompt('fix the build', 'fix the build')).toBe(true);
    expect(isForkPrompt(`fix the build${META}`, 'fix the build')).toBe(true);
    expect(isForkPrompt('  fix the build\n', 'fix the build ')).toBe(true);
    // A longer prompt that merely starts with the text is another prompt.
    expect(isForkPrompt('fix the build and the tests', 'fix the build')).toBe(false);
    expect(isForkPrompt('fix', 'fix the build')).toBe(false);
  });

  it('is found by its occurrence among identical prompts, skipping what is not one', () => {
    const messages = [
      { role: 'user', text: `start${META}` },
      { role: 'assistant', text: 'continue' },
      { role: 'user', text: 'continue' },
      { role: 'user', text: 'check the logs' },
      { role: 'user', text: 'continue' },
    ];
    const userText = (m: { role: string; text: string }) => (m.role === 'user' ? m.text : undefined);
    expect(findForkPrompt(messages, userText, { from: 'c', text: 'start', occurrence: 0 })).toBe(0);
    expect(findForkPrompt(messages, userText, { from: 'c', text: 'continue', occurrence: 0 })).toBe(2);
    expect(findForkPrompt(messages, userText, { from: 'c', text: 'continue', occurrence: 1 })).toBe(4);
    expect(findForkPrompt(messages, userText, { from: 'c', text: 'continue', occurrence: 2 })).toBe(-1);
    expect(findForkPrompt(messages, userText, { from: 'c', text: 'never sent', occurrence: 0 })).toBe(-1);
  });
});
