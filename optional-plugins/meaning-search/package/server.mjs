#!/usr/bin/env node
// Entry of the plugin: MCP on stdin and stdout, running under `node --permission`.
import { format } from 'node:util';
import { serve } from './mcp.mjs';

const toStderr = (...args) => process.stderr.write(`${format(...args)}\n`);
console.log = toStderr;
console.info = toStderr;
console.debug = toStderr;

// Loaded on the first call: the model takes a second and some hundreds of MB.
const load = async () => (await import('./model.mjs')).loadModel();
serve(load, process.stdin, process.stdout).on('close', () => process.exit(0));
