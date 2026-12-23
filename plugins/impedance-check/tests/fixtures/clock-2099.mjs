// Test-only preload (`node --import`): the process's clock reads 2099-01-01, so dated factory data
// reads as overdue. Used by mcp/server.test.mjs; never loaded by the plugin itself.
const RealDate = Date;
const FIXED = RealDate.parse('2099-01-01T00:00:00Z');
globalThis.Date = class extends RealDate {
  constructor(...args) {
    super(...(args.length ? args : [FIXED]));
  }
  static now() {
    return FIXED;
  }
};
