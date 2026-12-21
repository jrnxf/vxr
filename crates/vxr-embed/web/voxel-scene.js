// <script src="https://vxr.jrnxf.co/embed/v1/voxel-scene.js" async></script>
// <voxel-scene src="scene.vxrb" alt="A voxel island" autorotate>
//   <img src="scene.png" alt="">
// </voxel-scene>
//
// One tag for a vxr scene. This script may come from another site than the page: it fetches
// the glue and the wasm from beside itself (CORS), and the scene from `src`, beside the page. The poster shows at once: an <img> child (best, the browser
// fetches it while it still parses the page) or a `poster` attribute. The viewer (the wasm
// beside this script) loads only when the element first comes on screen, draws only while it
// is on screen, and every element on a page shares one GPU device. Drag or the arrow keys
// turn the scene, and a pinch (a trackpad's, or two fingers) zooms it. Two fingers moving
// together, a middle-drag or Space and drag pan it; a double-tap, a double-click or `.`
// puts the first view back. A plain wheel, a trackpad's two-finger scroll and a one-finger
// swipe up or down are left alone, so the page keeps its scroll. `src` is a brick
// scene file or a .vox file. Without WebGPU, or when anything fails, the poster stays and a
// short note says why.
//
// Events, each with `detail` holding times in ms and, on failure, `error`:
// `vxr-frame` (the first frame is on screen), `vxr-nowebgpu`, `vxr-error`.
//
// Third-party notices: licenses.txt, beside this file. Keep it with the viewer's files.
(() => {
  const BASE = new URL('.', document.currentScript ? document.currentScript.src : location.href);
  // The glue and the wasm of this build (crates/vxr-embed/build stamps it), so a cached glue
  // never meets a newer wasm, or the other way round.
  const BUILD = 'dev';
  const now = () => performance.now();
  let engine = null;

  // The glue, the wasm and the device, once per page.
  function loadEngine() {
    if (!engine) {
      engine = (async () => {
        const wasm = WebAssembly.compileStreaming(fetch(new URL('vxr_embed_bg.wasm?v=' + BUILD, BASE)));
        const glue = await import(new URL('vxr_embed.js?v=' + BUILD, BASE).href);
        await glue.default({ module_or_path: await wasm });
        const err = await glue.gpu_init();
        if (err) throw new Error(err);
        return glue;
      })();
    }
    return engine;
  }

  const STYLE =
    ':host{display:block;position:relative;aspect-ratio:16/10;overflow:hidden;border-radius:12px;background:#e7e4dc;contain:content}' +
    ':host(:focus-visible){outline:2px solid #2f6fed;outline-offset:2px}' +
    'canvas,img,::slotted(img){position:absolute;inset:0;width:100%;height:100%;display:block}' +
    'img,::slotted(img){object-fit:cover;transition:opacity .25s}' +
    'canvas{touch-action:pan-y;cursor:grab}' +
    ':host([data-live]) img,:host([data-live]) ::slotted(img){opacity:0;pointer-events:none}' +
    'p{position:absolute;left:8px;bottom:8px;max-width:calc(100% - 16px);box-sizing:border-box;margin:0;padding:4px 8px;' +
    'border-radius:6px;background:rgba(20,20,20,.72);color:#fff;font:12px/1.4 system-ui,sans-serif}' +
    'p:empty{display:none}' +
    '@media (prefers-reduced-motion:reduce){img,::slotted(img){transition:none}}';

  class VoxelScene extends HTMLElement {
    constructor() {
      super();
      this.t = { created: now() };
      const root = this.attachShadow({ mode: 'open' });
      root.innerHTML = '<style>' + STYLE + '</style><canvas></canvas><img alt=""><slot></slot><p role="status"></p>';
      this.canvas = root.querySelector('canvas');
      this.img = root.querySelector('img');
      this.note = root.querySelector('p');
      this.reset();
      this.pointers = new Map();
    }

    connectedCallback() {
      this.setAttribute('role', 'img');
      if (this.hasAttribute('alt')) this.setAttribute('aria-label', this.getAttribute('alt'));
      const poster = this.getAttribute('poster');
      if (this.querySelector('img')) this.img.remove();
      else if (poster && !this.img.src) this.img.src = poster;
      else if (!poster) this.img.remove();
      if (!navigator.gpu) {
        this.t.noWebGPU = true;
        this.note.textContent = 'This browser has no WebGPU, so the scene shows as a picture.';
        this.emit('nowebgpu');
        return;
      }
      this.io = new IntersectionObserver((es) => {
        this.visible = es[es.length - 1].isIntersecting;
        if (!this.visible) return;
        if (!this.started) this.start();
        else this.kick();
      });
      this.io.observe(this);
    }

    disconnectedCallback() {
      if (this.io) this.io.disconnect();
      if (this.ro) this.ro.disconnect();
      this.visible = false;
    }

    emit(type) {
      this.dispatchEvent(new CustomEvent('vxr-' + type, { detail: this.t }));
    }

    // The poster comes back, with why.
    fail(e) {
      this.viewer = null;
      delete this.dataset.live;
      this.t.error = String(e && e.message ? e.message : e);
      this.note.textContent = 'The live scene could not load, so it shows as a picture.';
      console.warn('voxel-scene: ' + this.t.error);
      this.emit('error');
    }

    async start() {
      this.started = true;
      const t = this.t;
      t.visible = now();
      try {
        const file = fetch(this.getAttribute('src')).then((r) => {
          if (!r.ok) throw new Error('the scene file answered ' + r.status);
          return r.arrayBuffer();
        });
        const glue = await loadEngine();
        t.engine = now();
        // What this device can draw: the longest side and the most pixels of a picture.
        this.max = [glue.gpu_max_side(), glue.gpu_max_pixels()];
        const viewer = new glue.Viewer(this.canvas);
        const err = viewer.load(new Uint8Array(await file));
        if (err) throw new Error(err);
        t.loaded = now();
        this.viewer = viewer;
        if (!this.draw()) throw new Error('the first frame did not draw');
        await glue.gpu_done();
        this.ro = new ResizeObserver(() => this.kick());
        this.ro.observe(this);
        this.setupInput();
        requestAnimationFrame(() => {
          if (!this.viewer) return;
          t.frame = now();
          this.dataset.live = '';
          this.emit('frame');
          this.loop();
        });
      } catch (e) {
        this.fail(e);
      }
    }

    draw() {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const r = this.getBoundingClientRect();
      let w = Math.max(1, Math.round(r.width * dpr));
      let h = Math.max(1, Math.round(r.height * dpr));
      // A very large element draws in fewer pixels, stretched by CSS, never in more than the
      // device can hold: a refused picture would end this scene.
      const [side, pixels] = this.max;
      const k = Math.min(1, side / w, side / h, Math.sqrt(pixels / (w * h)));
      if (k < 1) {
        w = Math.max(1, Math.floor(w * k));
        h = Math.max(1, Math.floor(h * k));
      }
      if (this.canvas.width !== w || this.canvas.height !== h) {
        this.canvas.width = w;
        this.canvas.height = h;
      }
      this.frames = (this.frames || 0) + 1;
      this.viewer.look_at(this.look[0], this.look[1], this.look[2]);
      return this.viewer.render(this.yaw, this.pitch, this.zoom, w, h);
    }

    loop() {
      if (this.raf || !this.viewer) return;
      const tick = (ts) => {
        this.raf = 0;
        if (!this.visible || !this.viewer) return;
        const spin = this.hasAttribute('autorotate') && !this.pointers.size && !matchMedia('(prefers-reduced-motion:reduce)').matches;
        if (spin) {
          this.yaw += Math.min(ts - (this.last || ts), 50) * 0.00025;
          this.dirty = true;
        }
        this.last = ts;
        if (this.dirty) {
          this.dirty = false;
          if (!this.draw()) return this.fail('the GPU device failed');
        }
        if (spin || this.dirty) this.raf = requestAnimationFrame(tick);
      };
      this.raf = requestAnimationFrame(tick);
    }

    kick() {
      this.dirty = true;
      this.loop();
    }

    // Zoom by `f` (under 1 is closer): no nearer than the scene's bounding sphere
    // (VIEW_HALF_FOV in crates/vxr-core/src/bricks.rs), no further than three times the first view.
    zoomBy(f) {
      const z = Math.max(0.35, Math.min(3, this.zoom * f));
      if (z === this.zoom) return;
      this.zoom = z;
      this.kick();
    }

    turn(dx, dy) {
      this.yaw -= dx;
      this.pitch = Math.max(-1.2, Math.min(1.45, this.pitch + dy));
      this.kick();
    }

    // Move the point the camera looks at by `dx`, `dy` CSS pixels in the view plane, so the
    // scene follows the pointer at that point's depth. It stays inside the box of the voxels
    // (the viewer clamps it too), as the editor keeps its pivot, so the scene cannot get lost.
    pan(dx, dy) {
      const f = this.viewer && this.viewer.framing();
      if (!f || f.length < 5) return;
      const r = this.getBoundingClientRect();
      if (!r.height) return;
      // The eye's distance, as `view_distance` in crates/vxr-core/src/bricks.rs, and the
      // cells one CSS pixel spans there.
      const aspect = r.width / r.height;
      const dist = (Math.max(f[3], 0.5) / Math.sin(f[4])) * (aspect < 1 ? 1 / aspect : 1) * this.zoom;
      const s = (2 * dist * Math.tan(f[4])) / r.height;
      const [sy, cy, sp, cp] = [Math.sin(this.yaw), Math.cos(this.yaw), Math.sin(this.pitch), Math.cos(this.pitch)];
      const right = [cy, 0, -sy];
      const up = [-sy * sp, cp, -cy * sp];
      this.look = this.look.map((v, a) => Math.max(-f[a], Math.min(f[a], v + (up[a] * dy - right[a] * dx) * s)));
      this.kick();
    }

    // The first view. The app traces its poster from the same one (VIEW_YAW and VIEW_PITCH
    // in crates/vxr-core/src/bricks.rs), so the live scene takes over in place.
    reset() {
      this.yaw = 0.7;
      this.pitch = 0.5;
      this.zoom = 1;
      this.look = [0, 0, 0];
      if (this.viewer) this.kick();
    }

    setupInput() {
      const c = this.canvas;
      const ps = this.pointers;
      // Two fingers: how far apart and their midpoint, for a pinch and a pan together.
      const pair = () => {
        const [p, q] = [...ps.values()];
        return { d: Math.hypot(p.x - q.x, p.y - q.y) || 1, x: (p.x + q.x) / 2, y: (p.y + q.y) / 2 };
      };
      // Start again from the fingers down now: two pinch and pan, one or three do nothing
      // until all are lifted, so nothing jumps.
      const regroup = () => {
        this.drag = null;
        this.two = ps.size === 2 ? pair() : null;
      };
      let tap = null;
      let lastTap = null;
      c.addEventListener('pointerdown', (e) => {
        const middle = e.button === 1 && e.pointerType === 'mouse';
        if (e.button !== 0 && !middle) return;
        ps.set(e.pointerId, { x: e.clientX, y: e.clientY });
        if (ps.size === 1) {
          // A middle-drag or Space and drag pans, as in the editor; any other drag turns.
          const pan = middle || this.space;
          this.drag = { x: e.clientX, y: e.clientY, id: e.pointerId, pan };
          c.style.cursor = pan ? 'move' : 'grabbing';
          tap = e.pointerType === 'mouse' ? null : { x: e.clientX, y: e.clientY, t: e.timeStamp };
        } else {
          tap = null;
          regroup();
        }
        c.setPointerCapture(e.pointerId);
      });
      c.addEventListener('pointermove', (e) => {
        const p = ps.get(e.pointerId);
        if (!p) return;
        p.x = e.clientX;
        p.y = e.clientY;
        if (tap && Math.hypot(e.clientX - tap.x, e.clientY - tap.y) > 10) tap = null;
        if (this.two && ps.size === 2) {
          // The spread zooms about the middle and the midpoint pans; a twist does nothing.
          const n = pair();
          this.zoomBy(this.two.d / n.d);
          this.pan(n.x - this.two.x, n.y - this.two.y);
          this.two = n;
          return;
        }
        const d = this.drag;
        if (!d || d.id !== e.pointerId) return;
        if (d.pan) this.pan(e.clientX - d.x, e.clientY - d.y);
        else this.turn((e.clientX - d.x) * 0.008, (e.clientY - d.y) * 0.008);
        d.x = e.clientX;
        d.y = e.clientY;
      });
      const up = (e) => {
        if (!ps.delete(e.pointerId)) return;
        if (ps.size) regroup();
        else {
          this.drag = null;
          this.two = null;
          c.style.cursor = '';
          this.last = 0;
          this.kick();
        }
        // A double-tap puts the first view back: two short taps close in time and place.
        if (e.type === 'pointerup' && tap && e.timeStamp - tap.t < 300) {
          if (lastTap && tap.t - lastTap.t < 350 && Math.hypot(tap.x - lastTap.x, tap.y - lastTap.y) < 30) {
            lastTap = null;
            this.reset();
          } else lastTap = tap;
        }
        tap = null;
      };
      c.addEventListener('pointerup', up);
      c.addEventListener('pointercancel', up);
      // A double-click does the same with a mouse.
      c.addEventListener('dblclick', (e) => {
        e.preventDefault();
        this.reset();
      });
      // A middle press would start the browser's autoscroll.
      c.addEventListener('mousedown', (e) => {
        if (e.button === 1) e.preventDefault();
      });
      // Two fingers on the scene are the scene's: `pan-y` alone lets a two-finger swipe up
      // or down scroll the page. One finger still scrolls it.
      c.addEventListener('touchmove', (e) => {
        if (e.touches.length === 2) e.preventDefault();
      }, { passive: false });
      // A trackpad pinch: Chrome and Firefox send it as a wheel with Ctrl held, which would
      // zoom the page. A plain wheel stays the page's.
      c.addEventListener('wheel', (e) => {
        if (!e.ctrlKey) return;
        e.preventDefault();
        this.zoomBy(Math.exp(e.deltaY * 0.01));
      }, { passive: false });
      // Safari sends a trackpad pinch as gesture events instead; a touch pinch also fires
      // them, but the pointer events above already carry it.
      let g = 1;
      c.addEventListener('gesturestart', (e) => { e.preventDefault(); g = 1; });
      c.addEventListener('gesturechange', (e) => {
        e.preventDefault();
        if (ps.size >= 2) return;
        this.zoomBy(g / e.scale);
        g = e.scale;
      });
      // While the scene has the focus: the arrow keys turn it, `.` puts the first view back
      // (the editor's Frame scene key), and Space held makes a drag pan. None of them
      // scrolls the page.
      if (!this.hasAttribute('tabindex')) this.tabIndex = 0;
      const keys = { ArrowLeft: [0.15, 0], ArrowRight: [-0.15, 0], ArrowUp: [0, 0.1], ArrowDown: [0, -0.1] };
      this.addEventListener('keydown', (e) => {
        if (e.altKey || e.ctrlKey || e.metaKey) return;
        const k = keys[e.key];
        if (k) this.turn(k[0], k[1]);
        else if (e.key === '.') this.reset();
        else if (e.key === ' ') {
          this.space = true;
          if (!this.drag) c.style.cursor = 'move';
        } else return;
        e.preventDefault();
      });
      const spaceUp = () => {
        this.space = false;
        if (!this.drag) c.style.cursor = '';
      };
      this.addEventListener('keyup', (e) => {
        if (e.key === ' ') spaceUp();
      });
      this.addEventListener('blur', spaceUp);
    }
  }

  if (!customElements.get('voxel-scene')) customElements.define('voxel-scene', VoxelScene);
})();
