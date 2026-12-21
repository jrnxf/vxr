import { BEACON } from './headers';
import { body, json, type Limits, nameOf, newVersion, problem, type Store, USED } from './projects';
import { voxProblem } from './vox';

// Public links: a signed-in account publishes a snapshot of a scene, and anybody with the link
// sees it, with no sign-in. The link is unlisted (a random id, `noindex`), not secret.
//
// For the signed-in account (`index.ts` checks the session and the Origin):
//
//   PUT    /api/shares/:project   publish, or update the link: the body is the .vox and then the
//                                 poster PNG, whose length x-vxr-poster gives (0 for none);
//                                 x-vxr-name, and x-vxr-copy 1 or 0 (kept as it was when absent)
//   PATCH  /api/shares/:project   {"copy": true|false}: show "Open a copy" or not
//   DELETE /api/shares/:project   unpublish: the link stops working
//
// The account's links come with its projects list (GET /api/projects). `:project` is the
// project the snapshot comes from, one link per project, so publishing again updates the same
// link. Deleting the project from the library, or the account, unpublishes it too.
//
// For anybody:
//
//   GET /s/:id       the page: the scene in the <voxel-scene> viewer, its name, and (when the
//                    owner allows it) Open a copy in vxr and Download .vox
//   GET /s/:id.vox   the snapshot
//   GET /s/:id.png   its poster
//
// A link the owner of vxr took down (`blocked`, set by hand in D1, see docs/deploy.md)
// answers 410. Snapshots count against the account's limit with its projects (`USED`), and an
// account has at most `Limits.shares` links.
import type { Env } from './index';

/** The largest poster: the editor traces it at 1280 x 800. */
export const POSTER_BYTES = 4 * 1024 * 1024;

interface Row {
  id: string;
  user_id: string;
  project: string;
  name: string;
  rev: string;
  size: number;
  poster: number;
  copy: number;
  blocked: number;
  created_at: number;
  updated_at: number;
}

/** A public link as the owner's API shows it. */
export interface Share {
  id: string;
  project: string;
  name: string;
  /** The link, on the host that answered. */
  url: string;
  copy: boolean;
  size: number;
  poster: number;
  created: number;
  updated: number;
}

const PROJECT = /^[A-Za-z0-9_-]{1,64}$/;
const SHARE = /^[A-Za-z0-9]{10}$/;
const ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789';

function show(r: Row, origin: string): Share {
  return {
    id: r.id,
    project: r.project,
    name: r.name,
    url: `${origin}/s/${r.id}`,
    copy: r.copy > 0,
    size: r.size,
    poster: r.poster,
    created: r.created_at,
    updated: r.updated_at,
  };
}

/** A fresh link id: 10 characters of 62, about 59 bits, by rejection so each is as likely. */
function newId(): string {
  let out = '';
  while (out.length < 10) {
    for (const b of crypto.getRandomValues(new Uint8Array(16))) {
      if (b < 248 && out.length < 10) out += ALPHABET[b % 62];
    }
  }
  return out;
}

const prefix = (user: string, id: string) => `${user}/~share/${id}/`;
const voxKey = (r: Pick<Row, 'user_id' | 'id' | 'rev'>) => `${prefix(r.user_id, r.id)}${r.rev}.vox`;
const posterKey = (r: Pick<Row, 'user_id' | 'id' | 'rev'>) => `${prefix(r.user_id, r.id)}${r.rev}.png`;

export async function listShares(db: D1Database, user: string, origin: string): Promise<Share[]> {
  const { results } = await db.prepare('select * from share where user_id = ? order by updated_at desc').bind(user).all<Row>();
  return results.map((r) => show(r, origin));
}

function byProject(db: D1Database, user: string, project: string): Promise<Row | null> {
  return db.prepare('select * from share where user_id = ? and project = ?').bind(user, project).first<Row>();
}

/** Why `bytes` is not a poster, or null when it is a PNG. */
function posterProblem(bytes: Uint8Array): string | null {
  const magic = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
  if (bytes.length < 33 || magic.some((b, i) => bytes[i] !== b)) return 'not a PNG';
  if (new TextDecoder('latin1').decode(bytes.subarray(12, 16)) !== 'IHDR') return 'not a PNG';
  return null;
}

/** The owner's calls: `rest` is the path after /api/shares. */
export async function shares(req: Request, env: Store, user: string, rest: string[], limits: Limits): Promise<Response> {
  const [project, ...more] = rest;
  if (project === undefined || more.length) return problem(404, 'not_found');
  if (!PROJECT.test(project)) return problem(400, 'bad_id');
  switch (req.method) {
    case 'PUT':
      return publish(req, env, user, project, limits);
    case 'PATCH':
      return setCopy(req, env, user, project);
    case 'DELETE': {
      if (!(await unshare(env, user, project))) return problem(404, 'not_found');
      return new Response(null, { status: 204 });
    }
    default:
      return problem(405, 'method');
  }
}

async function publish(req: Request, env: Store, user: string, project: string, limits: Limits): Promise<Response> {
  const posterLength = Number(req.headers.get('x-vxr-poster') ?? '0');
  if (!Number.isInteger(posterLength) || posterLength < 0) return problem(400, 'bad_poster');
  if (posterLength > POSTER_BYTES) return problem(413, 'poster_too_large', { limit: POSTER_BYTES });
  const bytes = await body(req, limits.file + posterLength);
  if (!bytes) return problem(413, 'file_too_large', { limit: limits.file });
  if (posterLength > bytes.length) return problem(400, 'bad_poster');
  const vox = bytes.subarray(0, bytes.length - posterLength);
  const poster = bytes.subarray(bytes.length - posterLength);
  if (vox.length > limits.file) return problem(413, 'file_too_large', { limit: limits.file });
  const bad = voxProblem(vox);
  if (bad) return problem(400, 'not_vox', { detail: bad });
  if (poster.length) {
    const wrong = posterProblem(poster);
    if (wrong) return problem(400, 'not_png', { detail: wrong });
  }
  const name = nameOf(req);
  const copyHeader = req.headers.get('x-vxr-copy');
  const current = await byProject(env.DB, user, project);
  const copy = copyHeader === null ? (current?.copy ?? 1) : copyHeader === '0' ? 0 : 1;
  const now = Date.now();
  const next = { user_id: user, id: current?.id ?? newId(), rev: newVersion() };
  await env.PROJECTS.put(voxKey(next), vox, { httpMetadata: { contentType: 'application/octet-stream' } });
  if (poster.length) await env.PROJECTS.put(posterKey(next), poster, { httpMetadata: { contentType: 'image/png' } });
  const drop = () => env.PROJECTS.delete([voxKey(next), posterKey(next)]);
  // The row goes in only if nobody published this project in between and the account still has
  // room (and, for a new link, links to spare); the bytes go first so a row never points at a
  // missing object.
  let res: D1Result;
  try {
    res = current
      ? await env.DB.prepare(
          `update share set name = ?, rev = ?, size = ?, poster = ?, copy = ?, updated_at = ?
           where user_id = ? and project = ? and rev = ?
             and ${USED} - ? - ? + ? + ? <= ?`,
        )
          .bind(
            name,
            next.rev,
            vox.length,
            poster.length,
            copy,
            now,
            user,
            project,
            current.rev,
            user,
            user,
            current.size,
            current.poster,
            vox.length,
            poster.length,
            limits.account,
          )
          .run()
      : await env.DB.prepare(
          `insert into share (id, user_id, project, name, rev, size, poster, copy, created_at, updated_at)
           select ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
           where ${USED} + ? + ? <= ?
             and (select count(*) from share where user_id = ?) < ?
           on conflict do nothing`,
        )
          .bind(
            next.id,
            user,
            project,
            name,
            next.rev,
            vox.length,
            poster.length,
            copy,
            now,
            now,
            user,
            user,
            vox.length,
            poster.length,
            limits.account,
            user,
            limits.shares,
          )
          .run();
  } catch (e) {
    // The account was deleted since the publish began: no user for the row to belong to.
    await drop();
    throw e;
  }
  if (res.meta.changes !== 1) {
    await drop();
    const now2 = await byProject(env.DB, user, project);
    if ((now2?.rev ?? null) !== (current?.rev ?? null)) return problem(409, 'conflict');
    if (!current) {
      const n = await env.DB.prepare('select count(*) as n from share where user_id = ?').bind(user).first<{ n: number }>();
      if ((n?.n ?? 0) >= limits.shares) return problem(429, 'too_many_shares', { limit: limits.shares });
    }
    return problem(413, 'quota', { limit: limits.account });
  }
  if (current) await env.PROJECTS.delete([voxKey(current), posterKey(current)]);
  const row = await byProject(env.DB, user, project);
  return json({ share: show(row!, new URL(req.url).origin) }, current ? 200 : 201);
}

async function setCopy(req: Request, env: Store, user: string, project: string): Promise<Response> {
  let copy: unknown;
  try {
    copy = ((await req.json()) as { copy?: unknown }).copy;
  } catch {
    return problem(400, 'bad_body');
  }
  if (typeof copy !== 'boolean') return problem(400, 'bad_body');
  const res = await env.DB.prepare('update share set copy = ? where user_id = ? and project = ?')
    .bind(copy ? 1 : 0, user, project)
    .run();
  if (res.meta.changes !== 1) return problem(404, 'not_found');
  return json({ share: show((await byProject(env.DB, user, project))!, new URL(req.url).origin) });
}

/** Unpublishes `project`'s link, if it has one: whether it had. */
export async function unshare(env: Store, user: string, project: string): Promise<boolean> {
  const r = await byProject(env.DB, user, project);
  if (!r) return false;
  await env.DB.prepare('delete from share where user_id = ? and id = ?').bind(user, r.id).run();
  // A publish that lands after this finds no row to update and deletes its own bytes. List
  // twice to also take what one put before it noticed.
  for (let i = 0; i < 2; i++) {
    const listed = await env.PROJECTS.list({ prefix: prefix(user, r.id) });
    if (listed.objects.length) await env.PROJECTS.delete(listed.objects.map((o) => o.key));
  }
  return true;
}

// The public side.

const PAGE_CSP = [
  "default-src 'none'",
  // Cloudflare Web Analytics' beacon, named on the privacy page.
  `script-src 'self' 'wasm-unsafe-eval' ${BEACON.script}`,
  // The viewer's shadow root carries its own <style>.
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self'",
  `connect-src 'self' ${BEACON.connect}`,
  "font-src 'self'",
  "base-uri 'none'",
  "form-action 'none'",
  "frame-ancestors 'none'",
].join('; ');

const PUBLIC_HEADERS = {
  'x-robots-tag': 'noindex',
  'referrer-policy': 'no-referrer',
  'x-content-type-options': 'nosniff',
};

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!);

/** The cube of the logo (assets/logo/mark.svg). */
const MARK =
  '<svg viewBox="0 0 256 256" aria-hidden="true" class="mark">' +
  '<path fill="currentColor" d="M128 17.44 L174.77 44.44 L128 71.44 L81.23 44.44 Z M128 125.44 L174.77 152.44 L128 179.44 L81.23 152.44 Z M174.77 44.44 L221.53 71.44 L174.77 98.44 L128 71.44 Z M81.23 44.44 L128 71.44 L81.23 98.44 L34.47 71.44 Z"/>' +
  '<path fill="#A1A1A1" d="M34.47 125.44 L81.23 152.44 L81.23 206.44 L34.47 179.44 Z M81.23 152.44 L128 179.44 L128 233.44 L81.23 206.44 Z M128 71.44 L174.77 98.44 L174.77 152.44 L128 125.44 Z M34.47 71.44 L81.23 98.44 L81.23 152.44 L34.47 125.44 Z"/>' +
  '<path fill="#525252" d="M221.53 125.44 L174.77 152.44 L174.77 206.44 L221.53 179.44 Z M174.77 152.44 L128 179.44 L128 233.44 L174.77 206.44 Z M221.53 71.44 L174.77 98.44 L174.77 152.44 L221.53 125.44 Z M128 71.44 L81.23 98.44 L81.23 152.44 L128 125.44 Z"/>' +
  '</svg>';

function page(status: number, title: string, head: string, main: string, foot = ''): Response {
  const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>${esc(title)}</title>
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/share.css">
${head}
</head>
<body>
<header><a class="brand" href="/about">${MARK}<span>vxr</span></a></header>
<main>${main}</main>
<footer>${foot}</footer>
</body>
</html>`;
  return new Response(html, {
    status,
    headers: {
      'content-type': 'text/html; charset=utf-8',
      'content-security-policy': PAGE_CSP,
      'cache-control': 'public, max-age=60',
      ...PUBLIC_HEADERS,
    },
  });
}

function gone(status: 404 | 410): Response {
  const [title, note] =
    status === 410
      ? ['This scene was taken down', 'It broke the rules for public links, so vxr no longer shows it.']
      : ['No scene at this link', 'Its owner may have unpublished it, or the link is not complete.'];
  return page(
    status,
    `${title} · vxr`,
    '',
    `<div class="gone"><h1>${title}</h1><p>${note}</p><a class="button" href="/">Open vxr</a></div>`,
  );
}

/** `/s/<rest>` for anybody. */
export async function publicShare(req: Request, env: Env, rest: string): Promise<Response> {
  if (req.method !== 'GET' && req.method !== 'HEAD') return problem(405, 'method');
  const m = /^([A-Za-z0-9]+)(\.vox|\.png)?$/.exec(rest);
  if (!m || !SHARE.test(m[1])) return gone(404);
  const [, id, ext] = m;
  const r = await env.DB.prepare('select * from share where id = ?').bind(id).first<Row>();
  if (!r) return ext ? problem(404, 'not_found') : gone(404);
  if (r.blocked) return ext ? problem(410, 'taken_down') : gone(410);
  const url = new URL(req.url);
  if (ext) {
    if (ext === '.png' && !r.poster) return problem(404, 'not_found');
    const obj = await env.PROJECTS.get(ext === '.vox' ? voxKey(r) : posterKey(r));
    if (!obj) return problem(404, 'not_found');
    const headers: Record<string, string> = {
      'content-type': ext === '.vox' ? 'application/octet-stream' : 'image/png',
      'cache-control': 'public, max-age=300',
      etag: `"${r.rev}"`,
      ...PUBLIC_HEADERS,
    };
    if (ext === '.vox') headers['x-vxr-name'] = encodeURIComponent(r.name);
    return new Response(req.method === 'HEAD' ? null : obj.body, { headers });
  }
  const link = `${url.origin}/s/${r.id}`;
  const name = esc(r.name);
  const v = encodeURIComponent(r.rev);
  const poster = r.poster ? `/s/${r.id}.png?v=${v}` : '';
  const head = [
    '<script src="/embed/v1/voxel-scene.js" defer></script>',
    `<meta property="og:title" content="${name}">`,
    '<meta property="og:description" content="A voxel scene made in vxr. Drag to turn it.">',
    '<meta property="og:type" content="website">',
    `<meta property="og:url" content="${esc(link)}">`,
    poster ? `<meta property="og:image" content="${esc(url.origin + poster)}">` : '',
    `<meta name="twitter:card" content="${poster ? 'summary_large_image' : 'summary'}">`,
  ]
    .filter(Boolean)
    .join('\n');
  const file = r.name.toLowerCase().endsWith('.vox') ? r.name : `${r.name}.vox`;
  const actions = r.copy
    ? `<a class="button" href="/?open=s/${r.id}">Open a copy in vxr</a>` +
      `<a class="button ghost" href="/s/${r.id}.vox?v=${v}" download="${esc(file)}">Download .vox</a>`
    : '';
  const main =
    `<h1>${name}</h1>` +
    `<voxel-scene src="/s/${r.id}.vox?v=${v}" alt="${name}">${poster ? `<img src="${poster}" alt="">` : ''}</voxel-scene>` +
    `<div class="bar"><span class="hint">Drag to turn it, pinch to zoom, and drag with two fingers or Space to pan. Double-tap to reset.</span><span class="actions">${actions}</span></div>`;
  const report = env.REPORT_EMAIL
    ? ` · <a href="mailto:${esc(env.REPORT_EMAIL)}?subject=${esc(encodeURIComponent(`Report a vxr scene: ${link}`))}">Report</a>`
    : '';
  const foot = `Published with <a href="/about">vxr</a>, a voxel scene editor${report}`;
  return page(200, `${r.name} · vxr`, head, main, foot);
}
