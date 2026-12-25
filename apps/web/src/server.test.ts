import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { RETRY_MS, fileOfPage, followServer } from './server';

class FakeSocket {
  static opened: FakeSocket[] = [];
  onmessage?: (event: { data: string }) => void;
  onclose?: () => void;

  constructor(readonly url: string) {
    FakeSocket.opened.push(this);
  }

  close(): void {
    this.onclose?.();
  }
}

/** Follows a server that gives these answers, one for each question. `null` is a server that is gone. */
async function follow(...answers: Array<string | null>) {
  const seen: string[] = [];
  const stop = followServer(
    async () => {
      const answer = answers.shift();
      if (!answer) throw new Error('Failed to fetch');
      return answer;
    },
    {
      here: (health) => seen.push(`here: ${health}`),
      away: () => seen.push('away'),
      message: (text) => seen.push(text),
    },
  );
  await vi.advanceTimersByTimeAsync(0);
  return { seen, stop };
}

describe('the connection to the server', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal('WebSocket', FakeSocket);
    vi.stubGlobal('location', { origin: 'https://hedge.example' });
    FakeSocket.opened = [];
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('says that the server is away, and asks again until it answers', async () => {
    const { seen } = await follow(null, null, 'chipnet');
    expect(seen).toEqual(['away']);
    await vi.advanceTimersByTimeAsync(RETRY_MS - 1);
    expect(seen).toEqual(['away']);
    await vi.advanceTimersByTimeAsync(1);
    expect(seen).toEqual(['away', 'away']);
    expect(FakeSocket.opened).toEqual([]);
    await vi.advanceTimersByTimeAsync(RETRY_MS);
    expect(seen).toEqual(['away', 'away', 'here: chipnet']);
    expect(FakeSocket.opened.map(({ url }) => url)).toEqual(['wss://hedge.example/ws']);
  });

  it('passes messages on, and connects again when the connection ends', async () => {
    const { seen } = await follow('first', 'second');
    FakeSocket.opened[0].onmessage?.({ data: 'a price' });
    FakeSocket.opened[0].close();
    await vi.advanceTimersByTimeAsync(RETRY_MS);
    FakeSocket.opened[1].onmessage?.({ data: 'another price' });
    expect(seen).toEqual(['here: first', 'a price', 'here: second', 'another price']);
  });

  it('is quiet once it is stopped', async () => {
    const connected = await follow('chipnet', 'chipnet');
    connected.stop();
    const waiting = await follow(null, 'chipnet');
    waiting.stop();
    await vi.advanceTimersByTimeAsync(10 * RETRY_MS);
    expect([connected.seen, waiting.seen]).toEqual([['here: chipnet'], ['away']]);
    expect(FakeSocket.opened).toHaveLength(1);
  });
});

it('finds the files of the page', () => {
  expect(fileOfPage('optn-hedge-logo.svg')).toBe('/optn-hedge-logo.svg');
});
