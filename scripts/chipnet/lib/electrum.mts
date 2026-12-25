import net from 'node:net';

const [host, port] = (process.env.ELECTRUM ?? 'chipnet.imaginary.cash:50001').split(':');

export interface Coin {
  tx_hash: string;
  tx_pos: number;
  value: number;
}

interface Answer {
  id: number;
  result?: unknown;
  error?: unknown;
}

/** A connection to an Electrum server. It is plain TCP, which is enough for coins without a value. */
export function electrum() {
  const waiting = new Map<number, { done: (result: never) => void; failed: (error: Error) => void }>();
  let id = 0;
  let text = '';
  const socket = net.connect(Number(port), host).setEncoding('utf8');
  socket.setTimeout(20_000, () => socket.destroy(new Error(`${host}:${port} does not answer.`)));
  socket.on('error', (error) => waiting.forEach(({ failed }) => failed(error)));
  socket.on('data', (chunk) => {
    const lines = (text + chunk).split('\n');
    text = lines.pop() ?? '';
    for (const line of lines) {
      const { id: answered, result, error } = JSON.parse(line) as Answer;
      const question = waiting.get(answered);
      waiting.delete(answered);
      if (error) question?.failed(new Error(JSON.stringify(error)));
      else question?.done(result as never);
    }
  });
  return {
    ask: <T,>(method: string, ...params: unknown[]): Promise<T> =>
      new Promise((done, failed) => {
        id += 1;
        waiting.set(id, { done, failed });
        socket.write(`${JSON.stringify({ id, method, params })}\n`);
      }),
    close: () => socket.end(),
  };
}
