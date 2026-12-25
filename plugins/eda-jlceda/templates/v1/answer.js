// What every script ends with: the answer as JSON text of ASCII characters only, which is all the
// CLI passes on unchanged (`session.rs`, `code_file`). It also refuses a result of more than 8 MiB,
// so a long answer stays in the editor and is fetched in pieces (`session.rs`, `fetch_left`).
const __NEXTEDA_TEXT__ = JSON.stringify(__NEXTEDA_ANSWER__ ?? null)
  .replace(/[\u0080-\uffff]/g, c => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));
if (__NEXTEDA_TEXT__.length <= 4000000) return __NEXTEDA_TEXT__;
const __NEXTEDA_KEY__ = String(Math.random());
(globalThis.__NEXTEDA_LEFT__ ??= {})[__NEXTEDA_KEY__] = __NEXTEDA_TEXT__;
return {key:__NEXTEDA_KEY__, length:__NEXTEDA_TEXT__.length};
