// The embed check's server (crates/vxr-embed/check), on 127.0.0.1.
//
//   node check-server.js <port> <dir> [<dir>...]
//     The built viewer files, the generated scenes and the check's pages, from the folders.
//   node check-server.js --hosted <headers> <port> <dist>
//     The viewer as vxr.jrnxf.co hosts it: dist's files under /embed/v1/ only, with the headers
//     that the site's _headers file (crates/vxr-web/www/_headers) gives that path.
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');

const args = process.argv.slice(2);
const hosted = args[0] === '--hosted' ? args.splice(0, 2)[1] : null;
const [port, ...dirs] = args;
const types = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };

// The rules of a Cloudflare _headers file: a path pattern (`*` matches anything), then its
// indented `Name: value` lines. A header that two matching rules set gets both values.
const rules = [];
if (hosted) {
  for (const line of fs.readFileSync(hosted, 'utf8').split('\n')) {
    if (!line.trim() || line.trim().startsWith('#')) continue;
    if (/^\s/.test(line)) {
      const i = line.indexOf(':');
      rules[rules.length - 1].headers.push([line.slice(0, i).trim(), line.slice(i + 1).trim()]);
    } else {
      const re = line.trim().replace(/[.+?^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*');
      rules.push({ re: new RegExp('^' + re + '$'), headers: [] });
    }
  }
}
const headersFor = (pathname) => {
  const out = {};
  for (const r of rules.filter((r) => r.re.test(pathname))) {
    for (const [k, v] of r.headers) out[k] = out[k] ? out[k] + ', ' + v : v;
  }
  return out;
};

http
  .createServer((req, res) => {
    const pathname = new URL(req.url, 'http://x').pathname;
    if (hosted && !pathname.startsWith('/embed/v1/')) {
      res.writeHead(404).end('not found');
      return;
    }
    const name = path.basename(pathname) || 'index.html';
    const file = dirs.map((d) => path.join(d, name)).find((f) => fs.existsSync(f));
    if (!file) {
      res.writeHead(404).end('not found');
      return;
    }
    const type = types[path.extname(file)] || 'application/octet-stream';
    const extra = hosted ? headersFor(pathname) : { 'Cache-Control': 'no-store' };
    res.writeHead(200, { 'Content-Type': type, ...extra });
    fs.createReadStream(file).pipe(res);
  })
  .listen(+port, '127.0.0.1');
