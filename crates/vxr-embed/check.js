async (stage) => {
  // The embed in a real page (crates/vxr-embed/check opens check.html, and check-cross.html
  // for the cross stage): one stage per call, so the check can take a screenshot between them.
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const until = async (f, ms = 15000) => {
    for (let t = 0; t < ms && !f(); t += 50) await sleep(50);
    return !!f();
  };
  const out = [];
  const step = (what, ok, extra = '') => out.push(`${ok ? 'ok' : 'FAIL'} embed ${what}${ok ? '' : ': ' + extra}`);
  // Where the browser cannot show a WebGPU canvas (headless Chrome on a CI runner with a software
  // GPU: the device works and the viewer runs, but the canvas reads back empty), the steps that
  // read pixels print "skip" and everything else still runs. crates/vxr-embed/check sets it.
  const pixels = !window.__vxrNoPixels;
  const seen = (what, ok, extra = '') => (pixels ? step(what, ok, extra) : out.push(`skip embed ${what} (no pixels to read here)`));
  const $ = (id) => document.getElementById(id);
  const live = (el) => el.dataset.live !== undefined;
  // The picture an element draws now, as RGBA bytes.
  const grab = (el) => {
    el.draw();
    const c = new OffscreenCanvas(el.canvas.width, el.canvas.height);
    const g = c.getContext('2d', { willReadFrequently: true });
    g.drawImage(el.canvas, 0, 0);
    return g.getImageData(0, 0, c.width, c.height).data;
  };
  // Pixels that are not the sky (every sky channel is 198 or more), and their colours.
  const scene = (px) => {
    const colours = new Set();
    let n = 0;
    for (let i = 0; i < px.length; i += 4) {
      if (Math.min(px[i], px[i + 1], px[i + 2]) < 190) {
        n++;
        colours.add((px[i] << 16) | (px[i + 1] << 8) | px[i + 2]);
      }
    }
    return { share: n / (px.length / 4), colours: colours.size };
  };
  const differ = (a, b) => {
    if (a.length !== b.length) return -1;
    let n = 0;
    for (let i = 0; i < a.length; i += 4) if (a[i] !== b[i] || a[i + 1] !== b[i + 1] || a[i + 2] !== b[i + 2]) n++;
    return n;
  };
  const loaded = (file) => performance.getEntriesByType('resource').map((e) => new URL(e.name)).filter((u) => u.pathname.endsWith('/' + file));
  const wasms = () => loaded('vxr_embed_bg.wasm').length;
  const [a, b, c] = [$('bricks'), $('vox'), $('cut')];

  if (stage === 'first') {
    step('a brick scene file goes live on screen', await until(() => live(a) || a.t.error), a.t.error);
    const s = scene(grab(a));
    seen('the first frame shows lit voxels', s.share > 0.03 && s.colours >= 4, JSON.stringify(s));
    step('the picture is the element at up to 2x', a.canvas.width === Math.round(a.getBoundingClientRect().width * Math.min(devicePixelRatio, 2)), String(a.canvas.width));
    await sleep(400);
    step('the poster fades out under the live scene', getComputedStyle(a.querySelector('img')).opacity === '0');
    step('the tags below have not started', !b.started && !c.started && wasms() === 1, `${b.started} ${c.started} ${wasms()}`);
    step('the tag is an image with its alt text', a.getAttribute('role') === 'img' && a.getAttribute('aria-label') === 'A small voxel world');
    // The page keeps its scroll: no wheel handler, and touches pan the page up and down.
    const wheel = new WheelEvent('wheel', { deltaY: 120, bubbles: true, cancelable: true, composed: true });
    a.canvas.dispatchEvent(wheel);
    step('the wheel is left to the page', !wheel.defaultPrevented && getComputedStyle(a.canvas).touchAction === 'pan-y');
    // A pinch zooms the scene, not the page: a trackpad's (a wheel with Ctrl held) and two fingers.
    const far = grab(a);
    const pinch = new WheelEvent('wheel', { deltaY: -50, ctrlKey: true, bubbles: true, cancelable: true, composed: true });
    a.canvas.dispatchEvent(pinch);
    const near = grab(a);
    step('a trackpad pinch zooms the scene and not the page', pinch.defaultPrevented && Math.abs(a.zoom - Math.exp(-0.5)) < 1e-6 && (!pixels || differ(far, near) > 500),
      `${pinch.defaultPrevented} ${a.zoom} ${differ(far, near)}`);
    const pr = a.getBoundingClientRect();
    const finger = (type, id, x) => a.canvas.dispatchEvent(new PointerEvent(type, {
      clientX: pr.left + x, clientY: pr.top + 100, button: 0, buttons: type === 'pointerup' ? 0 : 1, pointerId: id, pointerType: 'touch', isPrimary: id === 1, bubbles: true,
    }));
    const zoomed = a.zoom;
    const turnedFrom = a.yaw;
    finger('pointerdown', 1, 200); finger('pointerdown', 2, 300);
    finger('pointermove', 2, 400); finger('pointerup', 2, 400); finger('pointerup', 1, 200);
    step('two fingers spreading zoom in, without turning', Math.abs(a.zoom - Math.max(0.35, zoomed / 2)) < 1e-6 && a.yaw === turnedFrom, `${a.zoom} ${a.yaw}`);
    a.zoom = 1;
    a.kick();
    const before = grab(a);
    const yaw = a.yaw;
    const r = a.getBoundingClientRect();
    const ptr = (type, x) => a.canvas.dispatchEvent(new PointerEvent(type, {
      clientX: r.left + x, clientY: r.top + 100, button: 0, buttons: type === 'pointerup' ? 0 : 1, pointerId: 7, isPrimary: true, bubbles: true,
    }));
    ptr('pointerdown', 100); ptr('pointermove', 200); ptr('pointerup', 200);
    const turned = grab(a);
    step('a drag turns the scene', Math.abs(a.yaw - (yaw - 0.8)) < 1e-6 && (!pixels || differ(before, turned) > 500), `${a.yaw} ${differ(before, turned)}`);
    const key = new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true, cancelable: true });
    a.dispatchEvent(key);
    step('the arrow keys turn it and it takes the focus', key.defaultPrevented && Math.abs(a.yaw - (yaw - 0.95)) < 1e-6 && a.tabIndex === 0, String(a.yaw));
    await sleep(200);
    const idle = a.frames;
    await sleep(300);
    step('a still scene draws nothing more', a.frames === idle, `${idle} ${a.frames}`);
  }

  if (stage === 'pan') {
    // Pan, and the three ways back to the first view. Each step starts from that view.
    a.reset();
    const home = grab(a);
    const r = a.getBoundingClientRect();
    const ev = (type, o) => a.canvas.dispatchEvent(new PointerEvent(type, {
      clientX: r.left + o.x, clientY: r.top + o.y, button: o.button || 0, buttons: type === 'pointerup' ? 0 : o.button === 1 ? 4 : 1,
      pointerId: o.id, pointerType: o.type || 'mouse', isPrimary: o.id === 1, bubbles: true,
    }));
    const finger = (type, id, x, y = 150) => ev(type, { id, x, y, type: 'touch' });
    // The look-at point along the view's right and up, as voxel-scene.js works them out.
    const along = () => {
      const [sy, cy, sp, cp] = [Math.sin(a.yaw), Math.cos(a.yaw), Math.sin(a.pitch), Math.cos(a.pitch)];
      const right = [cy, 0, -sy];
      const up = [-sy * sp, cp, -cy * sp];
      const dot = (v) => v.reduce((n, x, i) => n + x * a.look[i], 0);
      return { right: dot(right), up: dot(up) };
    };
    const same = (yaw, pitch) => a.yaw === yaw && a.pitch === pitch;
    const view = () => JSON.stringify({ yaw: a.yaw, pitch: a.pitch, zoom: a.zoom, look: a.look });
    const isHome = () => a.yaw === 0.7 && a.pitch === 0.5 && a.zoom === 1 && a.look.every((v) => v === 0);
    const f = a.viewer.framing();

    finger('pointerdown', 1, 200); finger('pointerdown', 2, 300);
    finger('pointermove', 1, 240); finger('pointermove', 2, 340);
    finger('pointerup', 2, 340); finger('pointerup', 1, 240);
    let g = along();
    const panned = grab(a);
    step('two fingers moving together pan the view without turning or zooming', same(0.7, 0.5) && a.zoom === 1 && g.right < -0.5 && Math.abs(g.up) < 1e-4
      && (!pixels || differ(home, panned) > 500), `${view()} ${differ(home, panned)}`);

    a.reset();
    finger('pointerdown', 1, 200); finger('pointerdown', 2, 300);
    finger('pointermove', 1, 170, 180); finger('pointermove', 2, 370, 180);
    finger('pointerup', 2, 370, 180); finger('pointerup', 1, 170, 180);
    g = along();
    step('a pinch and a pan together zoom and pan at once', same(0.7, 0.5) && Math.abs(a.zoom - 0.5) < 1e-6 && g.up > 0.5, view());

    const touch = (n) => {
      const ts = [...Array(n)].map((_, i) => new Touch({ identifier: i, target: a.canvas, clientX: r.left + 100 + i * 50, clientY: r.top + 100 }));
      const e = new TouchEvent('touchmove', { touches: ts, changedTouches: ts, cancelable: true, bubbles: true, composed: true });
      a.canvas.dispatchEvent(e);
      return e.defaultPrevented;
    };
    step('two fingers do not scroll the page, one finger still does', touch(2) && !touch(1) && getComputedStyle(a.canvas).touchAction === 'pan-y');

    a.reset();
    const press = new MouseEvent('mousedown', { button: 1, cancelable: true, bubbles: true });
    a.canvas.dispatchEvent(press);
    ev('pointerdown', { id: 3, x: 200, y: 150, button: 1 }); ev('pointermove', { id: 3, x: 260, y: 150, button: 1 }); ev('pointerup', { id: 3, x: 260, y: 150, button: 1 });
    g = along();
    step('a middle-drag pans and starts no autoscroll', press.defaultPrevented && same(0.7, 0.5) && g.right < -0.5 && Math.abs(g.up) < 1e-4, `${press.defaultPrevented} ${view()}`);

    a.reset();
    a.focus();
    const space = new KeyboardEvent('keydown', { key: ' ', code: 'Space', bubbles: true, cancelable: true });
    a.dispatchEvent(space);
    const y0 = scrollY;
    await sleep(50);
    step('Space on the focused scene does not scroll the page', space.defaultPrevented && scrollY === y0 && document.activeElement === a, `${space.defaultPrevented} ${scrollY}`);
    ev('pointerdown', { id: 4, x: 200, y: 150 }); ev('pointermove', { id: 4, x: 200, y: 210 }); ev('pointerup', { id: 4, x: 200, y: 210 });
    g = along();
    const spaced = same(0.7, 0.5) && g.up > 0.5 && Math.abs(g.right) < 1e-4;
    a.dispatchEvent(new KeyboardEvent('keyup', { key: ' ', code: 'Space', bubbles: true }));
    ev('pointerdown', { id: 4, x: 200, y: 150 }); ev('pointermove', { id: 4, x: 250, y: 150 }); ev('pointerup', { id: 4, x: 250, y: 150 });
    step('Space and drag pans, and a drag turns again once Space is up', spaced && Math.abs(a.yaw - 0.3) < 1e-6, view());

    // The look-at point stays inside the voxels' box however far the drag goes.
    ev('pointerdown', { id: 5, x: 200, y: 150, button: 1 }); ev('pointermove', { id: 5, x: 200 - 40000, y: 150 + 40000, button: 1 }); ev('pointerup', { id: 5, x: -39800, y: 40150, button: 1 });
    const edge = scene(grab(a));
    step('a pan stops at the edge of the scene, which stays in view', a.look.every((v, i) => Math.abs(v) <= f[i] + 1e-4) && a.look.some((v, i) => Math.abs(Math.abs(v) - f[i]) < 1e-4)
      && (!pixels || edge.share > 0.01), `${view()} ${JSON.stringify([...f])} ${JSON.stringify(edge)}`);

    a.zoomBy(0.6);
    a.canvas.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true }));
    step('a double-click puts the first view back', isHome() && (!pixels || differ(home, grab(a)) === 0), view());

    a.pan(-30, 20); a.turn(0.3, 0.1); a.zoomBy(1.5);
    finger('pointerdown', 1, 300); finger('pointerup', 1, 300);
    await sleep(80);
    finger('pointerdown', 1, 304, 153); finger('pointerup', 1, 304, 153);
    step('a double-tap puts the first view back', isHome(), view());

    a.pan(-30, 20); a.turn(0.3, 0.1); a.zoomBy(1.5);
    const dot = new KeyboardEvent('keydown', { key: '.', bubbles: true, cancelable: true });
    a.dispatchEvent(dot);
    step('. puts the first view back', dot.defaultPrevented && isHome(), view());
    // Leave it panned for the screenshot.
    a.pan(-120, 0);
    a.kick();
  }

  if (stage === 'vox') {
    b.scrollIntoView();
    step('a .vox file goes live when scrolled to', await until(() => live(b) || b.t.error), b.t.error);
    step('one wasm serves every tag', wasms() === 1, String(wasms()));
    const n = b.frames;
    await sleep(400);
    step('autorotate draws while on screen', b.frames > n + 5, `${n} ${b.frames}`);
    scrollTo(0, 0);
    await sleep(300);
    const off = b.frames;
    await sleep(400);
    step('and nothing while off screen', b.frames === off, `${off} ${b.frames}`);
    // The .vox fallback and the brick scene file of the same scene are the same picture,
    // from the same view (left panned by the pan stage).
    b.removeAttribute('autorotate');
    [b.yaw, b.pitch, b.zoom, b.look] = [a.yaw, a.pitch, a.zoom, [...a.look]];
    const d = differ(grab(a), grab(b));
    seen('the .vox file and its brick scene file draw the same picture', d === 0, String(d));
  }

  if (stage === 'fail') {
    c.scrollIntoView();
    step('a damaged file is refused with the reason', (await until(() => c.t.error)) && c.t.error === 'the brick scene file is cut short', c.t.error);
    const note = c.shadowRoot.querySelector('p');
    step('its poster stays, with a note', !live(c) && getComputedStyle(c.shadowRoot.querySelector('img')).opacity === '1'
      && note.textContent === 'The live scene could not load, so it shows as a picture.' && note.getBoundingClientRect().height > 10, note.textContent);
    const gone = document.createElement('voxel-scene');
    gone.setAttribute('src', 'missing.vxrb');
    c.after(gone);
    step('a missing file says so', (await until(() => gone.t.error)) && gone.t.error === 'the scene file answered 404', gone.t.error);
    gone.remove();
    // A browser without WebGPU: the poster and a note, and nothing is fetched.
    const gpu = Object.getOwnPropertyDescriptor(Navigator.prototype, 'gpu');
    Object.defineProperty(Navigator.prototype, 'gpu', { get: () => undefined, configurable: true });
    const plain = document.createElement('voxel-scene');
    plain.setAttribute('src', 'world.vxrb');
    plain.setAttribute('poster', c.getAttribute('poster'));
    c.after(plain);
    await sleep(300);
    Object.defineProperty(Navigator.prototype, 'gpu', gpu);
    step('without WebGPU the poster stays with a note and nothing loads', plain.t.noWebGPU && !plain.started && !live(plain)
      && plain.shadowRoot.querySelector('p').textContent === 'This browser has no WebGPU, so the scene shows as a picture.'
      && plain.shadowRoot.querySelector('img').complete);
    plain.scrollIntoView({ block: 'center' });
  }
  if (stage === 'wide') {
    // One element far wider than a GPU texture may be (5000 px at 2x is 10,000 pixels; the
    // limit is 8192). It must still draw, in fewer pixels, and it must never take the other
    // scenes on the page down with it.
    scrollTo(0, 0);
    await sleep(200);
    const wide = document.createElement('voxel-scene');
    wide.id = 'wide';
    wide.setAttribute('src', 'world.vxrb');
    wide.style.cssText = 'width:5000px;max-width:none;aspect-ratio:10/1';
    a.before(wide);
    step('a scene wider than a GPU texture still goes live', await until(() => live(wide) || wide.t.error), wide.t.error);
    await sleep(300);
    const side = Math.max(wide.canvas.width, wide.canvas.height);
    step('its picture is drawn in fewer pixels, within the GPU limit', side <= 8192 && side >= 4096 && !wide.t.error, `${wide.canvas.width}x${wide.canvas.height} ${wide.t.error}`);
    const s = wide.viewer ? scene(grab(wide)) : { share: 0, colours: 0 };
    seen('and shows lit voxels', s.share > 0.005 && s.colours >= 4, JSON.stringify(s));
    a.scrollIntoView();
    a.kick();
    await sleep(300);
    step('the other scenes on the page still draw', !!a.viewer && a.draw() === true && live(a) && !a.t.error, `${a.t.error}`);
    wide.remove();
  }

  // check-cross.html on this origin, the viewer from another (?viewer=), as a page uses the
  // hosted https://vxr.jrnxf.co/embed/v1/voxel-scene.js.
  if (stage === 'cross') {
    const far = $('far');
    const viewer = new URL(new URLSearchParams(location.search).get('viewer'));
    step('the page and the viewer are on two origins', viewer.origin !== location.origin, viewer.origin);
    const script = Object.assign(document.createElement('script'), { src: viewer.href, async: true });
    document.head.append(script);
    step('a brick scene file goes live with the viewer from another origin', await until(() => live(far) || far.t?.error), far.t?.error);
    const s = scene(grab(far));
    seen('its first frame shows lit voxels', s.share > 0.03 && s.colours >= 4, JSON.stringify(s));
    const [glue, wasm, file] = ['vxr_embed.js', 'vxr_embed_bg.wasm', 'world.vxrb'].map((f) => loaded(f));
    const fromViewer = (u) => u.length === 1 && u[0].origin === viewer.origin && u[0].pathname.startsWith('/embed/v1/') && /^\?v=[0-9a-f]{16}$/.test(u[0].search);
    step('the glue and the wasm come from beside the loader, stamped with its build', fromViewer(glue) && fromViewer(wasm) && glue[0].search === wasm[0].search,
      [...glue, ...wasm].join(' '));
    step('the scene file comes from beside the page', file.length === 1 && file[0].origin === location.origin, file.join(' '));
    // What www/_headers gives /embed/v1/* (the check's server applies that file): CORS, so
    // these reads work at all, the right types and a short cache.
    const heads = await Promise.all(['voxel-scene.js', 'vxr_embed.js', 'vxr_embed_bg.wasm'].map(async (f) => {
      try {
        const r = await fetch(new URL(f, viewer), { mode: 'cors' });
        return [r.ok, r.headers.get('content-type'), r.headers.get('cache-control')];
      } catch (e) {
        return [false, String(e)];
      }
    }));
    const types = [/javascript/, /javascript/, /^application\/wasm/];
    step('the viewer files answer other origins with their types and a 5 minute cache',
      heads.every(([ok, type, cache], i) => ok && types[i].test(type) && cache === 'public, max-age=300'), JSON.stringify(heads));
  }
  return out.join('\n');
}
