// The list of token ids the package keeps, and a tokenizer.json cut down to it.

/**
 * `kept-ids.txt`: words separated by white space, each `gap` or `gap:count`. A word skips `gap`
 * ids after the last kept one and keeps the next `count` (one when left out). `#` starts a comment.
 */
export function parseIds(text) {
  const ids = [];
  let next = 0;
  for (const word of text.replace(/#.*$/gm, '').split(/\s+/)) {
    if (!word) continue;
    const match = /^(\d+)(?::(\d+))?$/.exec(word);
    if (!match) throw new Error(`kept ids: cannot read "${word}"`);
    next += Number(match[1]);
    for (let left = Number(match[2] ?? 1); left > 0; left--) ids.push(next++);
  }
  return ids;
}

/** The same tokenizer with only the ids in `keep` (ascending), numbered anew from 0. */
export function cutTokenizer(tokenizer, keep) {
  const renumbered = new Map(keep.map((old, id) => [old, id]));
  const move = (old) => {
    const id = renumbered.get(old);
    if (id === undefined) throw new Error(`the kept ids leave out ${old}, which the tokenizer names`);
    return id;
  };
  const { model, added_tokens: added, post_processor: post } = tokenizer;
  if (keep.at(-1) >= model.vocab.length) throw new Error('a kept id is past the end of the vocabulary');
  return {
    ...tokenizer,
    added_tokens: added.map((token) => ({ ...token, id: move(token.id) })),
    post_processor: {
      ...post,
      special_tokens: Object.fromEntries(
        Object.entries(post.special_tokens).map(([name, token]) => [name, { ...token, ids: token.ids.map(move) }]),
      ),
    },
    model: { ...model, unk_id: move(model.unk_id), vocab: keep.map((id) => model.vocab[id]) },
  };
}
