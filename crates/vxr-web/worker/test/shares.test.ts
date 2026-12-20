import { env } from 'cloudflare:workers';
import { describe, expect, it } from 'vitest';

import { type Client, png, vox, World } from './helpers';

// A new account each time, from its own IP so the sign-in email limits never apply.
let accounts = 0;
async function signedIn(w = new World(), ip?: string): Promise<Client> {
  const n = ++accounts;
  const c = w.client(ip ?? `203.0.113.${n}`);
  expect((await c.codeSignIn(`s${n}@example.com`)).status).toBe(200);
  return c;
}

/** The .vox then the poster, as the editor sends them. */
function publishBody(file: Uint8Array, poster: Uint8Array = new Uint8Array()): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(file.length + poster.length);
  out.set(file);
  out.set(poster, file.length);
  return out;
}

function publish(c: Client, project: string, file: Uint8Array, opts: { poster?: Uint8Array; name?: string; copy?: '0' | '1' } = {}) {
  const poster = opts.poster ?? new Uint8Array();
  const headers: Record<string, string> = {
    'x-vxr-poster': String(poster.length),
    'x-vxr-name': encodeURIComponent(opts.name ?? 'Island'),
  };
  if (opts.copy) headers['x-vxr-copy'] = opts.copy;
  return c.json(`/api/shares/${project}`, { method: 'PUT', headers, body: publishBody(file, poster) });
}

/** A link's path, to fetch it as a visitor. */
const at = (share: { url: string }) => new URL(share.url).pathname;

const bytes = async (res: Response) => new Uint8Array(await res.arrayBuffer());

/** Anybody: no session, no Origin. */
const visitor = () => new World().client('192.0.2.200');

describe('public links', () => {
  it('needs a session to publish, and a same-site Origin', async () => {
    expect((await publish(visitor(), 'p1', vox())).status).toBe(401);
    const a = await signedIn();
    const res = await a.json('/api/shares/p1', {
      method: 'PUT',
      headers: { origin: 'https://evil.example', 'x-vxr-poster': '0' },
      body: vox(),
    });
    expect(res.status).toBe(403);
  });

  it('publishes a snapshot anybody can see, and updates the same link', async () => {
    const a = await signedIn();
    const first = vox(3);
    const made = await publish(a, 'p1', first, { poster: png(), name: 'My <Island>' });
    expect(made.status).toBe(201);
    const share = made.body.share;
    expect(share).toMatchObject({
      project: 'p1',
      name: 'My <Island>',
      copy: true,
      size: first.length,
      url: `https://vxr.test/s/${share.id}`,
    });
    expect(share.id).toMatch(/^[A-Za-z0-9]{10}$/);

    const v = visitor();
    const pageRes = await v.fetch(at(share));
    expect(pageRes.status).toBe(200);
    expect(pageRes.headers.get('x-robots-tag')).toBe('noindex');
    expect(pageRes.headers.get('content-security-policy')).toContain("script-src 'self' 'wasm-unsafe-eval'");
    const html = await pageRes.text();
    // The name is escaped wherever it shows.
    expect(html).toContain('My &lt;Island&gt;');
    expect(html).not.toContain('<Island>');
    expect(html).toContain(`<voxel-scene src="/s/${share.id}.vox?v=`);
    expect(html).toContain(`href="/?open=s/${share.id}"`);
    expect(html).toContain('og:image');
    expect(await bytes(await v.fetch(`/s/${share.id}.vox`))).toEqual(first);
    expect(await bytes(await v.fetch(`/s/${share.id}.png`))).toEqual(png());

    // Publishing the project again keeps the link and shows the new snapshot.
    const second = vox(5);
    const updated = await publish(a, 'p1', second);
    expect(updated.status).toBe(200);
    expect(updated.body.share.id).toBe(share.id);
    expect(await bytes(await v.fetch(`/s/${share.id}.vox`))).toEqual(second);
    expect((await v.fetch(`/s/${share.id}.png`)).status).toBe(404);
    // The old snapshot's bytes are gone from R2.
    const kept = await env.PROJECTS.list({ prefix: `${(await a.me()).user.id}/~share/` });
    expect(kept.objects).toHaveLength(1);

    const list = await a.json('/api/projects');
    expect(list.body.shares).toMatchObject([{ id: share.id, project: 'p1' }]);
  });

  it('hides Open a copy when the owner turns it off', async () => {
    const a = await signedIn();
    const { body } = await publish(a, 'p1', vox(), { copy: '0' });
    expect(body.share.copy).toBe(false);
    expect(await (await visitor().fetch(at(body.share))).text()).not.toContain('Open a copy');
    const on = await a.json('/api/shares/p1', { method: 'PATCH', json: { copy: true } });
    expect(on.body.share.copy).toBe(true);
    expect(await (await visitor().fetch(at(body.share))).text()).toContain('Open a copy');
    // An update with no x-vxr-copy keeps the setting.
    expect((await publish(a, 'p1', vox(2))).body.share.copy).toBe(true);
  });

  it('stops the link on unpublish, on project delete and on account delete', async () => {
    const a = await signedIn();
    const one = (await publish(a, 'p1', vox())).body.share;
    expect((await a.fetch('/api/shares/p1', { method: 'DELETE' })).status).toBe(204);
    expect((await visitor().fetch(at(one))).status).toBe(404);
    expect((await visitor().fetch(`${at(one)}.vox`)).status).toBe(404);
    expect((await a.fetch('/api/shares/p1', { method: 'DELETE' })).status).toBe(404);

    expect((await a.put('p2', vox(), null)).status).toBe(201);
    const two = (await publish(a, 'p2', vox())).body.share;
    expect((await a.fetch('/api/projects/p2', { method: 'DELETE' })).status).toBe(204);
    expect((await visitor().fetch(at(two))).status).toBe(404);

    const three = (await publish(a, 'p3', vox())).body.share;
    const me = await a.me();
    expect((await a.fetch('/api/account', { method: 'DELETE', json: { email: me.user.email } })).status).toBe(204);
    expect((await visitor().fetch(at(three))).status).toBe(404);
    expect((await env.PROJECTS.list({ prefix: `${me.user.id}/` })).objects).toHaveLength(0);
  });

  it('counts snapshots against the account limit, and caps the links', async () => {
    // Above the 4 KB a project counts at least, so each file counts its own size.
    const w = new World({ account: 10_000, file: 9_000, shares: 2 });
    const a = await signedIn(w);
    expect((await a.put('p1', vox(1, 4_400), null)).status).toBe(201);
    // 4,400-odd bytes in the library: a 6,000-byte snapshot does not fit.
    const big = await publish(a, 'p1', vox(1, 6_000));
    expect(big.status).toBe(413);
    expect(big.body.error).toBe('quota');
    expect((await publish(a, 's1', vox())).status).toBe(201);
    expect((await a.me()).usage).toBeGreaterThan(vox(1, 4_400).length);
    expect((await publish(a, 's2', vox())).status).toBe(201);
    const third = await publish(a, 's3', vox());
    expect(third.status).toBe(429);
    expect(third.body.error).toBe('too_many_shares');
    // A save that would go over the limit with the snapshots counted is refused too.
    expect((await a.put('p2', vox(1, 5_400), null)).status).toBe(413);
    expect((await env.PROJECTS.list({ prefix: `${(await a.me()).user.id}/~share/` })).objects).toHaveLength(2);
  });

  it('refuses what is not a .vox and a poster that is not a PNG', async () => {
    const a = await signedIn();
    expect((await publish(a, 'p1', new TextEncoder().encode('not a vox file at all'))).body.error).toBe('not_vox');
    expect((await publish(a, 'p1', vox(), { poster: new Uint8Array(40) })).body.error).toBe('not_png');
    const lying = await a.json('/api/shares/p1', { method: 'PUT', headers: { 'x-vxr-poster': '99999' }, body: vox() });
    expect(lying.body.error).toBe('bad_poster');
  });

  it('answers 410 for a link taken down, and 404 for one that never was', async () => {
    const a = await signedIn();
    const share = (await publish(a, 'p1', vox())).body.share;
    await env.DB.prepare('update share set blocked = 1 where id = ?').bind(share.id).run();
    const page = await visitor().fetch(at(share));
    expect(page.status).toBe(410);
    expect(await page.text()).toContain('taken down');
    expect((await visitor().fetch(`${at(share)}.vox`)).status).toBe(410);
    expect((await visitor().fetch('/s/AAAAAAAAAA')).status).toBe(404);
  });
});
