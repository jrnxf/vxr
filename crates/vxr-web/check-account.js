async (stage, arg) => {
  // Sign-in from the editor's account popover, against `wrangler dev --local` (check runs it in
  // this order, reading each email's code and link from the wrangler log between stages):
  // 'landing' (at /about) presses the landing page's Sign in, which goes into the editor and
  // opens the popover; 'open' finds Sign in and opens the popover (and its privacy link); 'ask' types the email and
  // presses Enter, which runs Turnstile (the always-pass test key) and has the Worker send the
  // email; 'wrong' types a wrong code; 'code' types the code from the email (arg); 'menu' opens
  // the signed-in menu; 'out' signs out; 'listen' notes the account channel; 'link' finds this
  // page signed in after the email's link was opened in another tab. 'down' is the account page
  // when the server fails. 'landed', 'landed-out' and
  // 'expired' run on the account page itself (/account, Preact pre-rendered, no editor): 'landed'
  // is the tab the email's link opened (signed in, usage, the way back, the strict policy),
  // 'landed-out' presses its Sign out, 'expired' is a link that was used (?link=expired: the
  // message, the email form). Then, in the editor tab again: 'again' finds it signed out (the
  // account page signed out), 'save' puts the scene in the library, 'export' downloads the
  // library as one zip, 'delete' opens Delete account and checks the email must be typed,
  // 'deleted' types it and deletes the account. Between them, 'publish' publishes the scene to
  // a public link (its last line is `link <url>` for check to open), 'shared' runs on that
  // link's page (anybody's view of it) and presses Open a copy, 'copied' is the editor that
  // opened with the copy, and 'unpublish' takes the link down in the first editor tab.
  // 'down' runs on the account page of the static check server, whose /api/me fails (500) until
  // /__me/off makes it answer that sign-in is off: the error view, its second try, Try again.
  if (stage === 'down') {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const waitFor = async (f, ms = 8000) => { for (let t = 0; !f() && t < ms; t += 30) await sleep(30); return f(); };
    const shownId = () => document.querySelector('main > section:not([hidden])')?.id;
    const lines = [];
    const note = (what, ok, extra = '') => lines.push(`${ok ? 'ok' : 'FAIL'} ${what}${ok ? '' : ': ' + extra}`);
    await waitFor(() => shownId() && shownId() !== 'loading');
    // The calls this page made, not the server's count: in the whole check other pages ask too.
    const calls = performance.getEntriesByType('resource').filter((e) => new URL(e.name).pathname === '/api/me').length;
    const heading = document.querySelector('#error h1').textContent;
    note('a server that fails shows "could not reach the server" with Try again, not "Accounts are off", after a second try',
      shownId() === 'error' && /could not reach the server/.test(heading) && !!document.getElementById('retry') && calls === 2, JSON.stringify([shownId(), heading, calls]));
    await fetch('/__me/off');
    document.getElementById('retry').click();
    await waitFor(() => shownId() === 'off');
    note('Try again asks the server again, and "Accounts are off" shows only when the server says so', shownId() === 'off', String(shownId()));
    return lines.join('\n');
  }
  if (stage === 'shared') {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const waitFor = async (f, ms = 15000) => { for (let t = 0; !f() && t < ms; t += 50) await sleep(50); return f(); };
    const lines = [];
    const note = (what, ok, extra = '') => lines.push(`${ok ? 'ok' : 'FAIL'} ${what}${ok ? '' : ': ' + extra}`);
    const res = await fetch(location.href, { cache: 'no-store' });
    const tag = document.querySelector('voxel-scene');
    const open = document.querySelector('a[href^="/?open=s/"]');
    const download = document.querySelector('a[download]');
    note('a public link is a page anybody can open: its name, the scene in <voxel-scene>, Open a copy and Download .vox',
      res.status === 200 && !!document.querySelector('h1')?.textContent && !!tag && !!open && !!download
        && !!document.querySelector('meta[property="og:image"]'),
      JSON.stringify([res.status, document.querySelector('h1')?.textContent, !!tag, !!open, !!download]));
    note('the page is noindex, under a policy with no inline script, and sends no referrer',
      res.headers.get('x-robots-tag') === 'noindex' && /script-src 'self' 'wasm-unsafe-eval'/.test(res.headers.get('content-security-policy') ?? '')
        && res.headers.get('referrer-policy') === 'no-referrer' && !document.querySelector('script:not([src])'),
      JSON.stringify([...res.headers]));
    const vox = await fetch(new URL(tag.getAttribute('src'), location.href));
    const bytes = new Uint8Array(await vox.arrayBuffer());
    note('the snapshot is the .vox the editor sent', vox.ok && String.fromCharCode(...bytes.slice(0, 4)) === 'VOX ', JSON.stringify([vox.status, bytes.length]));
    // The viewer loads the snapshot and goes live (its CSP allows the wasm and its own style).
    const live = await waitFor(() => tag.dataset.live !== undefined || tag.t?.error);
    note('the viewer takes the snapshot live on the page', live && !tag.t?.error, String(tag.t?.error));
    lines.push(`open ${new URL(open.getAttribute('href'), location.href).href}`);
    return lines.join('\n');
  }
  if (stage === 'landed' || stage === 'landed-out' || stage === 'expired') {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const waitFor = async (f, ms = 8000) => { for (let t = 0; !f() && t < ms; t += 30) await sleep(30); return f(); };
    const shownId = () => document.querySelector('main > section:not([hidden])')?.id;
    const msg = () => document.getElementById('msg');
    const lines = [];
    const note = (what, ok, extra = '') => lines.push(`${ok ? 'ok' : 'FAIL'} ${what}${ok ? '' : ': ' + extra}`);
    if (stage === 'expired') {
      await waitFor(() => shownId() === 'out');
      note('a used link lands on the page with the expired message and the email form',
        shownId() === 'out' && msg().classList.contains('error') && /expired or was used/.test(msg().textContent), JSON.stringify([shownId(), msg().textContent]));
      const privacy = document.querySelector('#out a[href="/privacy"]');
      note('the sign-in form links the privacy page', !!privacy && privacy.offsetParent !== null && /privacy and terms/.test(privacy.textContent), String(privacy?.outerHTML));
      return lines.join('\n');
    }
    if (stage === 'landed-out') {
      document.getElementById('sign-out').click();
      await waitFor(() => shownId() === 'out' && /^Signed out/.test(msg().textContent));
      note('Sign out signs out here and says projects stay in this browser', shownId() === 'out' && /^Signed out/.test(msg().textContent), JSON.stringify([shownId(), msg().textContent]));
      return lines.join('\n');
    }
    await waitFor(() => shownId() === 'in');
    const policy = (await fetch('/account', { cache: 'no-store' })).headers.get('content-security-policy') ?? '';
    note('the email\'s link lands on the account page signed in, with the way back to the editor tab',
      shownId() === 'in' && document.getElementById('who').textContent === 'As ada@example.com.' && !document.getElementById('return').hidden
        && /of \d+ MB used/.test(document.querySelector('#in .usage').textContent), JSON.stringify([shownId(), document.getElementById('who').textContent]));
    note('the page is served pre-rendered under a policy with no inline script or style',
      !!document.getElementById('root') && !!policy && !/unsafe-inline/.test(policy) && !document.querySelector('style, script:not([src])'), policy);
    return lines.join('\n');
  }
  for (let i = 0; i < 300 && !window.vxr; i++) await new Promise((r) => setTimeout(r, 50));
  const c = document.getElementById('c');
  const frames = (n = 3) => new Promise((r) => { const f = () => (--n > 0 ? requestAnimationFrame(f) : r()); requestAnimationFrame(f); });
  const until = async (f, ms = 8000) => {
    const t = performance.now();
    while (!f() && performance.now() - t < ms) await new Promise((r) => setTimeout(r, 30));
    return f();
  };
  const st = () => JSON.parse(window.vxr.state());
  const at = (name) => Array.from(window.vxr.hit(name));
  const ptr = (type, x, y) => c.dispatchEvent(new PointerEvent(type, {
    clientX: x, clientY: y, button: type === 'pointermove' ? -1 : 0, buttons: type === 'pointerdown' ? 1 : 0,
    pointerId: 1, pointerType: 'mouse', isPrimary: true, bubbles: true, cancelable: true,
  }));
  const click = async (name) => {
    const [x, y] = at(name);
    ptr('pointermove', x, y); await frames();
    ptr('pointerdown', x, y); await frames();
    ptr('pointerup', x, y); await frames();
  };
  const key = async (k, mods = {}) => {
    const o = { key: k, bubbles: true, cancelable: true, ...mods };
    c.dispatchEvent(new KeyboardEvent('keydown', o));
    c.dispatchEvent(new KeyboardEvent('keyup', o));
    await frames(2);
  };
  const type = async (text) => { for (const ch of text) await key(ch); };
  const out = [];
  const step = (what, ok, extra = '') => out.push(`${ok ? 'ok' : 'FAIL'} ${what}${ok ? '' : ': ' + extra}`);
  await frames(10);
  const shown = () => st().signIn.shown;
  if (stage === 'landing') {
    const root = document.documentElement;
    await until(() => document.getElementById('land-open')?.classList.contains('ready'), 20000);
    document.querySelector('.land-top a[href="/account"]').click();
    await until(() => 'entered' in root.dataset && shown() === 'email');
    step('the landing page\'s Sign in goes into the editor and opens the popover at its email step',
      'entered' in root.dataset && location.pathname === '/' && shown() === 'email', JSON.stringify([location.pathname, root.dataset.landing, st().signIn]));
  } else if (stage === 'open') {
    await until(() => st().account !== 'off' && at('account').length === 2);
    let s = st();
    step('with the Worker, signed out, the top bar offers Sign in', s.account === 'out' && at('account').length === 2, JSON.stringify(s.account));
    await click('library');
    s = st();
    step('the library has no account row', s.projectsMenu && !at('projects-sign-in').length && !at('projects-account').length, JSON.stringify(s.projectsMenu));
    await key('Escape');
    await click('account');
    await until(() => shown() === 'email');
    step('Sign in opens the popover at its email step, the field focused', shown() === 'email' && window.vxr.wants_keyboard(), JSON.stringify(st().signIn));
    // Its Privacy and terms link opens the privacy page in a new tab (window.open, stood in for
    // here), with the popover left as it was.
    const opened = [];
    const open = window.open;
    window.open = (...args) => { opened.push(args); return null; };
    await click('account-privacy');
    await until(() => opened.length > 0, 2000);
    window.open = open;
    step('the email step links the privacy page in a new tab', opened.length === 1 && opened[0][0] === '/privacy' && opened[0][1] === '_blank' && shown() === 'email', JSON.stringify(opened));
  } else if (stage === 'ask') {
    if (shown() !== 'email') { await click('account'); await until(() => shown() === 'email'); }
    await click('account-email');
    await key('a', { metaKey: true });
    await type(arg);
    await key('Enter');
    await until(() => shown() === 'code' || st().signIn.error, 20000);
    const s = st();
    step(`Enter runs the bot check and the Worker sends the email; the popover asks for the code`, s.signIn.shown === 'code' && !s.signIn.error && !s.signIn.checking, JSON.stringify(s.signIn));
  } else if (stage === 'wrong') {
    await type('000000');
    await until(() => st().signIn.error);
    const s = st();
    step('a wrong code says so and stays on the code step', s.signIn.shown === 'code' && /doesn't match/.test(s.signIn.error ?? '') && s.account === 'out', JSON.stringify([s.signIn, s.account]));
  } else if (stage === 'code') {
    await new Promise((r) => setTimeout(r, 500)); // the wrong code's cells clear
    await type(arg);
    await until(() => shown() === 'done' || st().signIn.error);
    const done = shown() === 'done';
    await until(() => shown() === null, 4000);
    const s = st();
    step('the code from the email signs in: the check, then the popover closes and says who signed in',
      done && s.signIn.shown === null && s.account.email === 'ada@example.com' && s.toast === 'Signed in as ada@example.com', JSON.stringify([done, s.signIn, s.account, s.toast]));
  } else if (stage === 'menu') {
    await click('account');
    await until(() => shown() === 'menu');
    await frames(20);
    step('signed in, the account opens its menu: email, library use, Sign out', shown() === 'menu' && at('account-sign-out').length === 2 && at('account-library').length === 2, JSON.stringify(st().signIn));
  } else if (stage === 'out') {
    await click('account-sign-out');
    await until(() => st().account === 'out' && shown() === null);
    const s = st();
    step('Sign out signs out and closes the popover', s.account === 'out' && s.signIn.shown === null, JSON.stringify([s.account, s.signIn]));
  } else if (stage === 'again') {
    window.vxr.check_account();
    await until(() => st().account === 'out');
    step('back in the editor tab, it finds the account page signed it out', st().account === 'out', JSON.stringify(st().account));
  } else if (stage === 'save') {
    await key('s', { metaKey: true });
    await until(() => st().account?.usage > 0 && /library/.test(st().toast ?? ''));
    const s = st();
    step('signed in, Save puts the scene in the library', s.account.usage > 0, JSON.stringify([s.account, s.toast]));
  } else if (stage === 'publish') {
    await key('Escape');
    await key('k', { metaKey: true });
    await type('publish to');
    await key('Enter');
    await until(() => st().publish);
    await frames(20);
    const asked = st().publish;
    await click('publish-go');
    await until(() => st().publish?.url && /^Published/.test(st().toast ?? ''), 60000);
    const s = st();
    step('Publish traces the poster and puts the scene at a public link',
      asked && !asked.url && asked.copy && /^http:\/\/127\.0\.0\.1:\d+\/s\/[A-Za-z0-9]{10}$/.test(s.publish?.url ?? '') && s.publish.copy && !s.publish.busy,
      JSON.stringify([asked, s.publish, s.toast]));
    const listed = await (await fetch('/api/projects', { cache: 'no-store' })).json();
    step('the library lists the link', listed.shares?.length === 1 && listed.shares[0].url === s.publish?.url, JSON.stringify(listed.shares));
    if (s.publish?.url) out.push(`link ${s.publish.url}`);
  } else if (stage === 'copied') {
    await until(() => st().voxels > 0 && location.search === '', 20000);
    const s = st();
    step('Open a copy opens the snapshot in the editor as a new scene, with no prompt',
      s.voxels > 0 && location.pathname === '/' && location.search === '' && !s.restore && s.name === arg,
      JSON.stringify([s.voxels, location.href, s.restore, s.name, arg]));
  } else if (stage === 'unpublish') {
    if (!st().publish) {
      await key('k', { metaKey: true });
      await type('publish to');
      await key('Enter');
      await until(() => st().publish?.url);
      await frames(20);
    }
    const url = st().publish?.url;
    await click('publish-unpublish');
    await until(() => st().publish && !st().publish.url, 10000);
    const gone = url ? (await fetch(url, { cache: 'no-store' })).status : 0;
    step('Unpublish takes the link down: it answers 404', gone === 404 && /^Unpublished/.test(st().toast ?? ''), JSON.stringify([url, gone, st().toast]));
    await key('Escape');
  } else if (stage === 'export') {
    // The download's name and bytes, as the page hands them over (a blob URL, then a click).
    let file = null;
    let blob = null;
    const anchorClick = HTMLAnchorElement.prototype.click;
    const objectUrl = URL.createObjectURL;
    URL.createObjectURL = (b) => { blob = b; return objectUrl(b); };
    HTMLAnchorElement.prototype.click = function () { file = { name: this.download, blob }; };
    try {
      await key('Escape');
      await click('account');
      await until(() => shown() === 'menu');
      await frames(20);
      await click('account-export');
      await until(() => file, 10000);
    } finally {
      HTMLAnchorElement.prototype.click = anchorClick;
      URL.createObjectURL = objectUrl;
    }
    const bytes = file?.blob ? new Uint8Array(await file.blob.arrayBuffer()) : new Uint8Array();
    const s = st();
    step('Export library downloads every scene in it as vxr-library.zip',
      file?.name === 'vxr-library.zip' && bytes[0] === 0x50 && bytes[1] === 0x4b && /^Exported 1 scene as vxr-library\.zip$/.test(s.toast ?? ''),
      JSON.stringify([file?.name, bytes.length, s.toast]));
  } else if (stage === 'delete') {
    await click('account');
    await until(() => shown() === 'menu');
    await click('account-delete');
    await until(() => shown() === 'delete');
    await frames(20);
    await click('account-delete-confirm');
    await new Promise((r) => setTimeout(r, 500));
    step('Delete account asks for the email typed again, and does nothing until it is',
      shown() === 'delete' && at('account-confirm').length === 2 && st().account?.email === 'ada@example.com', JSON.stringify([st().signIn, st().account]));
  } else if (stage === 'deleted') {
    await click('account-confirm');
    await type('ada@example.com');
    await key('Enter');
    // The reply signs out between frames; the popover closes at the next frame.
    await until(() => st().account === 'out' && st().signIn.shown === null && /^Deleted your account/.test(st().toast ?? ''), 10000);
    const s = st();
    const me = await (await fetch('/api/me', { cache: 'no-store' })).json();
    step('the email typed, Delete account deletes the account and its library and signs out',
      s.account === 'out' && s.signIn.shown === null && !me.user && /^Deleted your account/.test(s.toast ?? ''), JSON.stringify([s.account, s.signIn, s.toast, me]));
  } else if (stage === 'listen') {
    window.__heard = 0;
    new BroadcastChannel('vxr-account').onmessage = () => window.__heard++;
    out.push('ok listening');
  } else if (stage === 'link') {
    await until(() => st().account?.email);
    await until(() => shown() === 'done' || shown() === null, 3000);
    const s = st();
    step('the link opened in another tab signs this one in (the account page says so on its channel)',
      window.__heard > 0 && s.account.email === 'ada@example.com' && (s.signIn.shown === 'done' || s.toast === 'Signed in as ada@example.com'), JSON.stringify([window.__heard, s.account, s.signIn, s.toast]));
  }
  return out.join('\n');
}
