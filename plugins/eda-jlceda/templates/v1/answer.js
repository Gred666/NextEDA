// What every script ends with: the answer as JSON text of ASCII characters only, which is all the
// CLI passes on unchanged (`session.rs`, `code_file`).
return JSON.stringify(__NEXTEDA_ANSWER__ ?? null)
  .replace(/[\u0080-\uffff]/g, c => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"));
