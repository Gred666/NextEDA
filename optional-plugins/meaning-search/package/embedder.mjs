// The order texts are turned into vectors in, and how long one may be. The model is a parameter:
// `load()` gives `{ encode(text) -> token ids, embed(ids) -> Float32Array }`.

/** What the model takes; a longer text is cut and keeps its end token. */
export const MAX_TOKENS = 512;

const cut = (ids) => (ids.length > MAX_TOKENS ? [...ids.slice(0, MAX_TOKENS - 1), ids.at(-1)] : ids);

export class LoadError extends Error {}

/** `embed(kind, texts)` resolves to one vector per text, in order. */
export function createEmbedder(load) {
  const waiting = { query: [], passage: [] };
  let model;
  let working = false;

  // One worker, so the model is loaded once however many calls arrive together.
  async function work() {
    if (working) return;
    working = true;
    for (;;) {
      // The model runs on this thread: without a turn of the event loop between two texts, a
      // question sent meanwhile would not even be read until the whole call was done.
      await new Promise((resolve) => setImmediate(resolve));
      // A person is waiting for a question; nobody is waiting for one record.
      const job = waiting.query[0] ?? waiting.passage[0];
      if (!job) break;
      try {
        model ??= await load().catch((error) => {
          throw new LoadError(error.message);
        });
        const ids = cut(model.encode(`${job.kind}: ${job.texts[job.vectors.length]}`));
        job.vectors.push(await model.embed(ids));
        if (job.vectors.length < job.texts.length) continue;
        job.resolve(job.vectors);
      } catch (error) {
        job.reject(error);
      }
      waiting[job.kind].shift();
    }
    working = false;
  }

  return (kind, texts) =>
    new Promise((resolve, reject) => {
      waiting[kind].push({ kind, texts, vectors: [], resolve, reject });
      void work();
    });
}
