// The browser check, run inside the page by crates/vxr-web/check (chrome-devtools-axi eval).
// It drives the editor through the page's own DOM listeners (synthetic pointer, wheel and key
// events on the canvas), the file input and the download path, and returns one line per step:
// "ok <step>" or "FAIL <step>: <why>". The page must be dist/index.html at 1280x800.
async () => {
  const out = [];
  const c = document.getElementById('c');
  const frames = (n = 3) => new Promise((r) => {
    const f = () => (--n > 0 ? requestAnimationFrame(f) : r());
    requestAnimationFrame(f);
  });
  for (let i = 0; i < 300 && !window.vxr; i++) await frames(1);
  const st = () => JSON.parse(window.vxr.state());
  const step = (name, pass, why = '') => out.push(pass ? `ok ${name}` : `FAIL ${name}: ${why}`);
  if (!window.vxr) return 'FAIL start: the editor did not start';
  // Open and Save go through the file input and downloads, as in Safari and Firefox; the
  // projects steps put File System Access back with handles to files in the page's own
  // private storage.
  window.showOpenFilePicker = window.showSaveFilePicker = undefined;

  let buttons = 0;
  const bit = { 0: 1, 1: 4, 2: 2 };
  const ptr = (type, x, y, button = 0, mods = {}) => {
    if (type === 'pointerdown') buttons |= bit[button];
    if (type === 'pointerup') buttons &= ~bit[button];
    c.dispatchEvent(new PointerEvent(type, {
      clientX: x, clientY: y, button: type === 'pointermove' ? -1 : button, buttons,
      pointerId: 1, pointerType: 'mouse', isPrimary: true, bubbles: true, cancelable: true, ...mods,
    }));
  };
  const click = async (x, y, mods = {}) => {
    ptr('pointermove', x, y, 0, mods); await frames();
    ptr('pointerdown', x, y, 0, mods); await frames();
    ptr('pointerup', x, y, 0, mods); await frames();
  };
  const drag = async (x0, y0, x1, y1, button = 0, mods = {}) => {
    ptr('pointermove', x0, y0, button, mods); await frames();
    ptr('pointerdown', x0, y0, button, mods); await frames();
    for (let i = 1; i <= 8; i++) {
      ptr('pointermove', x0 + ((x1 - x0) * i) / 8, y0 + ((y1 - y0) * i) / 8, button, mods);
      await frames(1);
    }
    ptr('pointerup', x1, y1, button, mods); await frames();
  };
  const key = async (k, mods = {}) => {
    const o = { key: k, bubbles: true, cancelable: true, ...mods };
    const down = new KeyboardEvent('keydown', o);
    c.dispatchEvent(down);
    c.dispatchEvent(new KeyboardEvent('keyup', o));
    await frames();
    return down.defaultPrevented;
  };
  const cmd = { metaKey: true };
  const near = (a, b) => Math.abs(a - b) < 1e-3;
  const camMoved = (a, b) => a.cam.some((v, i) => !near(v, b.cam[i]));
  const bytes = () => window.vxr.save();
  const same = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);
  // The island's middle at 1280x800: a surface voxel, away from the panels.
  const [mx, my] = [640, 430];

  // The files of a stored (uncompressed) zip, by name, as bytes.
  const unzip = (z) => {
    const v = new DataView(z.buffer, z.byteOffset, z.byteLength);
    const files = {};
    for (let at = 0; at + 30 <= z.length && v.getUint32(at, true) === 0x04034b50;) {
      const [len, nl, el] = [v.getUint32(at + 18, true), v.getUint16(at + 26, true), v.getUint16(at + 28, true)];
      const name = String.fromCharCode(...z.slice(at + 30, at + 30 + nl));
      files[name] = z.slice(at + 30 + nl + el, at + 30 + nl + el + len);
      at += 30 + nl + el + len;
    }
    return files;
  };
  // A PNG slices download's size and how many of its pixels hold a voxel (not transparent).
  const slicePixels = async (blob) => {
    const img = await createImageBitmap(blob, { premultiplyAlpha: 'none', colorSpaceConversion: 'none' });
    const c = new OffscreenCanvas(img.width, img.height).getContext('2d');
    c.drawImage(img, 0, 0);
    const px = c.getImageData(0, 0, img.width, img.height).data;
    let filled = 0;
    for (let i = 3; i < px.length; i += 4) filled += px[i] !== 0;
    return { w: img.width, h: img.height, filled };
  };
  await frames(10);
  let s0 = st();
  step('starts with the island', s0.voxels > 100000 && s0.name === 'island.vox', JSON.stringify(s0));
  step('a browser that saw the tour starts without it', s0.tour.step === null && s0.tour.seen && !s0.tour.card, JSON.stringify(s0.tour));
  const original = bytes();
  const file = new Uint8Array(await (await fetch('scene.vox')).arrayBuffer());
  step('saving the opened island unedited gives back its bytes', same(original, file), `${original.length} vs ${file.length}`);
  // The chunks a lossless save must keep: everything but models and scene graph nodes.
  const others = (b) => {
    const v = new DataView(b.buffer, b.byteOffset, b.byteLength);
    const out = [];
    for (let at = 20; at + 12 <= b.length;) {
      const id = String.fromCharCode(...b.slice(at, at + 4));
      const end = at + 12 + v.getInt32(at + 4, true) + v.getInt32(at + 8, true);
      if (!['SIZE', 'XYZI', 'TDCZ', 'nTRN', 'nGRP', 'nSHP'].includes(id)) out.push(b.slice(at, end).join(','));
      at = end;
    }
    return out;
  };

  // Add, undo, redo.
  await click(mx, my);
  let s = st();
  step('click adds a voxel', s.voxels === s0.voxels + 1, `${s0.voxels} -> ${s.voxels}`);
  step('Cmd-Z is kept from the browser', await key('z', cmd));
  step('Cmd-Z undoes', st().voxels === s0.voxels && st().redo);
  await key('z', { metaKey: true, shiftKey: true });
  step('Cmd-Shift-Z redoes', st().voxels === s0.voxels + 1);
  await key('z', cmd);

  // Erase, by key and by the rail button.
  await key('e');
  step('E picks Erase', st().tool === 'Erase', st().tool);
  await click(mx, my);
  step('erase removes a voxel', st().voxels === s0.voxels - 1, `${st().voxels}`);
  await key('z', cmd);
  await key('a');
  await click(35, 119);
  s = st();
  step('the rail button picks Erase without editing', s.tool === 'Erase' && s.voxels === s0.voxels, JSON.stringify(s));
  await key('a');

  // Paint with another colour, then pick the colour back elsewhere.
  for (let i = 0; i < 9; i++) await key(']');
  const slot = st().slot;
  await key('p');
  await click(mx, my);
  s = st();
  step('paint recolours without adding', s.tool === 'Paint' && s.voxels === s0.voxels && !same(bytes(), original));
  await key('i');
  await click(mx, my);
  step('pick takes the painted colour', st().slot === slot, `${st().slot} vs ${slot}`);
  await key('[');
  await click(mx + 60, my + 20);
  step('pick takes another voxel colour', st().slot !== slot - 1, `${st().slot}`);
  await key('z', cmd);
  step('undo restores the painted voxel', same(bytes(), original));

  // Shapes and mirror.
  await key('a');
  await key('b');
  await drag(mx - 40, my, mx + 40, my + 20);
  s = st();
  step('B box drag adds a box', s.shape === 'Box' && s.voxels > s0.voxels + 10, `${s0.voxels} -> ${s.voxels}`);
  // The box's height follows the pointer until a click, Enter or Cmd-K places it; Escape drops it.
  const based = s.voxels;
  ptr('pointermove', mx + 40, my - 100); await frames();
  s = st();
  step('then moving up lifts the box live', s.lifting && s.voxels > based && s.span?.[0] === 'BOX', `${based} -> ${s.voxels}, ${JSON.stringify(s.span)}`);
  await key('Escape');
  s = st();
  step('Escape drops the lifted box', !s.lifting && same(bytes(), original), `${s.voxels}`);
  await drag(mx - 40, my, mx + 40, my + 20);
  ptr('pointermove', mx + 40, my - 100); await frames();
  const lifted = st().voxels;
  await click(mx + 40, my - 100);
  s = st();
  step('a click places the lifted box', !s.lifting && s.voxels === lifted && lifted > based, `${lifted}`);
  await key('z', cmd);
  step('box and height are one undo step', same(bytes(), original));
  await drag(mx - 40, my, mx + 40, my + 20);
  await key('Enter');
  s = st();
  step('Enter places it one layer high', !s.lifting && s.voxels === based, `${s.voxels}`);
  await key('z', cmd);
  await drag(mx - 40, my, mx + 40, my + 20);
  await key('k', cmd);
  for (const ch of 'place box') await key(ch);
  await key('Enter');
  s = st();
  step('Cmd-K Place box places it', !s.lifting && s.voxels === based && !s.cmdk, `${s.voxels}`);
  await key('z', cmd);
  await key('f');
  await click(mx, my);
  s = st();
  step('F face fill adds a layer', s.shape === 'Face' && s.voxels > s0.voxels + 1, `${s0.voxels} -> ${s.voxels}`);
  await key('z', cmd);
  await key('v');
  await key('m');
  // The mirrored cell can be inside the terrain, so try a few spots for one that adds two.
  let pair = false;
  for (const dx of [30, -50, 80, -110, 0]) {
    const n = st().voxels;
    await click(mx + dx, my + 10);
    pair ||= st().voxels === n + 2;
    await key('z', cmd);
  }
  step('M mirror adds the mirrored voxel too', st().mirror && pair);
  await key('m');

  // Line and center brushes: shown live while dragging, one undo step each.
  await key('l');
  ptr('pointermove', mx - 60, my); await frames();
  ptr('pointerdown', mx - 60, my); await frames();
  for (let i = 1; i <= 8; i++) { ptr('pointermove', mx - 60 + i * 15, my + i * 2); await frames(1); }
  s = st();
  ptr('pointerup', mx + 60, my + 16); await frames();
  step('L line drag shows the line live', s.shape === 'Line' && s.span && s.span[0] === 'LINE' && s.voxels > s0.voxels + 3 && st().voxels === s.voxels,
    JSON.stringify([s.span, s0.voxels, s.voxels, st().voxels]));
  await key('z', cmd);
  await key('c');
  ptr('pointermove', mx, my); await frames();
  ptr('pointerdown', mx, my); await frames();
  for (let i = 1; i <= 8; i++) { ptr('pointermove', mx + i * 8, my); await frames(1); }
  s = st();
  ptr('pointerup', mx + 64, my); await frames();
  const circle = st().voxels - s0.voxels;
  step('C circle drag grows from its centre', s.shape === 'Circle' && s.span && s.span[0] === 'RADIUS' && circle > 4, JSON.stringify([s.span, circle]));
  await key('z', cmd);
  await key('c');
  await drag(mx, my, mx + 64, my);
  step('C again: a sphere drag adds more than the circle', st().shape === 'Sphere' && st().voxels - s0.voxels > circle,
    `${st().voxels - s0.voxels} vs ${circle}`);
  await key('z', cmd);
  await key('v');

  // Mirror axes from the flyout, and the axis lock.
  await key('m');
  const chip = async (name) => { const h = window.vxr.hit(name); if (h.length) await click(h[0], h[1]); return h.length > 0; };
  const at = (name) => { const h = window.vxr.hit(name); return h.length ? h : null; };
  const clickAt = async (name) => { const h = at(name); if (h) await click(h[0], h[1]); return !!h; };
  const typeInto = async (name, text) => {
    await clickAt(name);
    await key('a', cmd);
    for (const ch of text) await key(ch);
    await key('Enter');
  };
  const shown = await chip('mirror-y');
  step('the mirror flyout adds Y', shown && JSON.stringify(st().mirrorAxes) === '[true,true,false]', JSON.stringify(st().mirrorAxes));
  await chip('mirror-x');
  await chip('mirror-y');
  step('turning off the last axis turns mirror off', !st().mirror && window.vxr.hit('mirror-x').length === 0, JSON.stringify(st()));
  await key('k');
  step('K locks X', st().lock === 'X' && window.vxr.hit('lock-x').length === 2, JSON.stringify(st().lock));
  await key('k');
  await key('k');
  await key('k');
  step('K again locks Y, Z, then off', st().lock === null);

  // The voxel brush's size: V again opens its flyout, + and -, the keys and Cmd-K, a size 3
  // add and erase on the island, each one undo step; back to 1 and Escape closes it.
  const before = bytes();
  await key('v');
  step('V again opens the size flyout', st().shape === 'Voxel' && st().sizePanel && !!at('size-plus'), JSON.stringify(st().sizePanel));
  await chip('size-plus');
  await chip('size-plus');
  step('the flyout + steps the size', st().brushSize === 3, `${st().brushSize}`);
  await key('-');
  const down = st().brushSize;
  await key('=');
  step('- and = step the size', down === 2 && st().brushSize === 3, `${down} ${st().brushSize}`);
  await key('k', cmd);
  for (const ch of 'smaller brush') await key(ch);
  await key('Enter');
  const smaller = st().brushSize;
  await key('=');
  step('Cmd-K "Smaller brush"', smaller === 2 && st().brushSize === 3, `${smaller}`);
  let n0 = st().voxels;
  await click(mx, my);
  const added = st().voxels - n0;
  await key('z', cmd);
  step('a size 3 click adds up to a 3x3x3 cube as one undo step', added > 9 && added <= 27 && same(bytes(), before), `${added}`);
  await key('e');
  n0 = st().voxels;
  await click(mx, my);
  const erased = n0 - st().voxels;
  await key('z', cmd);
  step('a size 3 erase takes up to 27 voxels into the face as one undo step', erased > 9 && erased <= 27 && same(bytes(), before), `${erased}`);
  await key('a');
  await chip('size-minus');
  await chip('size-minus');
  await key('-');
  const one = st().brushSize;
  await key('Escape');
  step('- stops at 1 and Escape closes the size flyout', one === 1 && !st().sizePanel && !at('size-plus'), `${one}`);

  // Selection and transform: S, colour click, Escape, box select, a live move drag, the
  // flyout, copy and paste, Backspace and Cmd-A, hollow and fill inside, crop and resize, each
  // edit undone again.
  await key('s');
  step('S picks the select tool and shows the selection flyout', st().tool === 'Select' && window.vxr.hit('rotate-y').length === 2, st().tool);
  await click(mx, my);
  const byColor = st().selected;
  step('a click selects every voxel of that color', byColor > 0 && st().voxels === s0.voxels, `${byColor}`);
  await click(mx, my, { shiftKey: false, altKey: true });
  step('Alt-click subtracts it again', st().selected === 0, `${st().selected}`);
  await click(mx, my);
  await key('Escape');
  step('Escape deselects', st().selected === 0);
  await drag(mx - 60, my - 40, mx + 60, my + 40);
  const boxed = st().selected;
  step('a box drag selects the voxels inside it', boxed > 0 && boxed !== byColor && same(bytes(), original), `${boxed}`);
  ptr('pointermove', mx, my); await frames();
  ptr('pointerdown', mx, my); await frames();
  for (let i = 1; i <= 6; i++) { ptr('pointermove', mx + i * 8, my); await frames(1); }
  const moving = st().span;
  ptr('pointerup', mx + 48, my); await frames();
  step('dragging the selection moves it live', moving && moving[0] === 'MOVE' && moving[1] !== '0,0,0' && !same(bytes(), original) && st().selected > 0, JSON.stringify(moving));
  await key('z', cmd);
  step('Cmd-Z puts the moved selection back', same(bytes(), original) && st().selected === boxed, `${st().selected}`);
  await chip('rotate-y');
  const turned = !same(bytes(), original);
  await key('z', cmd);
  await chip('flip-x');
  const flipped = !same(bytes(), original);
  await key('z', cmd);
  step('the flyout rotates and flips the selection, one undo step each', turned && flipped && same(bytes(), original));
  await key('c', cmd);
  ptr('pointermove', mx - 150, my + 60); await frames();
  await key('v', cmd);
  step('Cmd-C, Cmd-V pastes a copy at the pointer, selected', st().hasClip && !same(bytes(), original) && st().selected > 0, JSON.stringify([st().hasClip, st().selected, st().voxels - s0.voxels]));
  await key('z', cmd);
  // The pattern brush (T) stamps that copy: shown at the press, moved by the drag, one undo step.
  await key('a');
  await key('t');
  const stampKept = st().selected;
  ptr('pointermove', mx - 150, my + 60); await frames();
  ptr('pointerdown', mx - 150, my + 60); await frames();
  const stamped = st();
  for (let i = 1; i <= 6; i++) { ptr('pointermove', mx - 150 + i * 6, my + 60); await frames(1); }
  ptr('pointerup', mx - 114, my + 60); await frames();
  s = st();
  step('T pattern brush stamps the copy: live at the press, placed at the release', stamped.shape === 'Pattern' && stamped.span?.[0] === 'PATTERN' && stamped.voxels > s0.voxels && s.voxels > s0.voxels && s.span === null && s.selected === stampKept && window.vxr.hit('pattern').length === 2,
    JSON.stringify([stamped.shape, stamped.span, s0.voxels, stamped.voxels, s.voxels, s.selected, stampKept]));
  await key('z', cmd);
  step('the stamp is one undo step', same(bytes(), original));
  await key('v');
  await key('s');
  await click(mx, my);
  const v0 = st().voxels;
  await key('Backspace');
  step('Backspace deletes the selection', st().voxels === v0 - byColor && st().selected === 0, `${v0} -> ${st().voxels}`);
  await key('z', cmd);
  await key('a', cmd);
  step('Cmd-A selects every voxel', st().selected === st().voxels, `${st().selected}`);
  // Invert: everything inverts to nothing, nothing to everything (the flyout's Invert), one
  // colour's voxels to the rest (Cmd-K); none of it edits the file.
  await key('I', { metaKey: true, shiftKey: true });
  const inverted = st().selected;
  await chip('invert');
  step('Cmd-Shift-I inverts all to none, the flyout\'s Invert none to all', inverted === 0 && st().selected === st().voxels, `${inverted} ${st().selected}`);
  await click(mx, my);
  await key('k', cmd);
  for (const ch of 'invert selection') await key(ch);
  await key('Enter');
  step('Cmd-K Invert selection selects every voxel but the clicked colour, with no edit', st().selected === st().voxels - byColor && same(bytes(), original), `${st().selected} of ${st().voxels}, ${byColor}`);
  await key('Escape');
  // Region select: the flyout's Face takes the clicked face of its colour, Cmd-K Click
  // selects volume every voxel connected to it, Color the colour again; no edit.
  await chip('click-face');
  await click(mx, my);
  const face = [st().region, st().selected];
  await key('k', cmd);
  for (const ch of 'click selects volume') await key(ch);
  await key('Enter');
  await click(mx, my);
  const volume = [st().region, st().selected];
  await chip('click-color');
  await click(mx, my);
  step('a click selects the face, the volume (Cmd-K) or the colour, with no edit', face[0] === 'Face' && face[1] > 0 && face[1] <= byColor && volume[0] === 'Volume' && volume[1] >= face[1] && st().region === 'Color' && st().selected === byColor && same(bytes(), original), JSON.stringify([face, volume, st().selected, byColor]));
  // The region option: with "Brush inside only" on, an erase click on a voxel outside the
  // selection (the clicked colour, once the selection is inverted) changes nothing, and
  // on a selected voxel it takes it.
  const limited = await chip('brush-inside') && st().brushInside;
  const limitToast = st().toast || '';
  await key('I', { metaKey: true, shiftKey: true });
  await key('e');
  await click(mx, my);
  const outside = same(bytes(), original);
  await key('I', { metaKey: true, shiftKey: true });
  const whole = st().voxels;
  await click(mx, my);
  const tookInside = whole - st().voxels;
  await key('z', cmd);
  await chip('brush-inside');
  await key('s');
  step('Brush inside only: erase leaves a voxel outside the selection and takes one inside it', limited && /^Erase and paint stay inside the selection \(/.test(limitToast) && outside && tookInside === 1 && !st().brushInside && same(bytes(), original) && st().selected === byColor, JSON.stringify([limited, limitToast, outside, tookInside, st().brushInside, st().selected, byColor]));
  await key('Escape');
  // Model tools on the whole island: hollow, fill inside, one undo step each.
  const solid = st().voxels;
  const hollowed = await chip('hollow') && st().voxels;
  step('the flyout hollows the model', hollowed > 0 && hollowed < solid, `${solid} -> ${hollowed}`);
  await chip('fill-in');
  const refilled = st().voxels;
  step('fill inside fills what the shell encloses', refilled >= solid, `${hollowed} -> ${refilled}`);
  await key('z', cmd);
  await key('z', cmd);
  step('hollow and fill inside are one undo step each', same(bytes(), original), `${st().voxels}`);
  // Crop to content and resize through the Bounds panel, one undo step each. The island
  // opens at its model's exact size, so first grow it 20 cells on X (10 on each side) for
  // crop to take off again.
  const fitted = st().bounds;
  await chip('resize');
  await typeInto('bounds-x', String(fitted[0] + 20));
  await key('Escape');
  const bounds0 = st().bounds;
  const grown = bytes();
  step('the Bounds panel grows the island', bounds0[0] === fitted[0] + 20 && st().voxels === solid, `${fitted} -> ${bounds0}`);
  await chip('crop');
  const bounds1 = st().bounds;
  step('the flyout crops the bounds to the island', bounds1.every((v, i) => v === fitted[i]) && st().voxels === solid, `${bounds0} -> ${bounds1}`);
  step('crop keeps every voxel: the save is the original bytes again', same(bytes(), original));
  await key('z', cmd);
  step('crop is one undo step', st().bounds.join() === bounds0.join(), `${st().bounds}`);
  step('Resize… opens the Bounds panel', (await chip('resize')) && st().boundsPanel && !!at('bounds-x'));
  await typeInto('bounds-x', String(bounds0[0] - 40));
  const narrowed = st().voxels;
  step('the X field resizes the bounds and erases what falls outside', st().bounds[0] === bounds0[0] - 40 && narrowed < solid, `${st().bounds} ${solid} -> ${narrowed}`);
  await key('z', cmd);
  step('resize is one undo step', same(bytes(), grown) && st().bounds.join() === bounds0.join(), `${st().bounds}`);
  await key('Escape');
  step('Escape closes the Bounds panel', !st().boundsPanel);
  await key('k', cmd);
  for (const ch of 'crop to content') await key(ch);
  await key('Enter');
  const bounds2 = st().bounds;
  await key('z', cmd);
  step('Cmd-K crops to content, and undo restores the bounds', bounds2.join() === bounds1.join() && st().bounds.join() === bounds0.join(), `${bounds2}`);
  await key('z', cmd);
  step('undoing the grow gives back the opened island', same(bytes(), original) && st().bounds.join() === fitted.join());
  await key('a');
  step('undo after every tool returns to the island', same(bytes(), original));

  // Camera and view: the View flyout, orthographic, the six side views by key, an edit from
  // the top orthographic view, isometric, O, Cmd-K, then back to perspective and framed.
  step('the camera bar opens the View flyout, and the rail has no view or frame button', (await chip('nav-views')) && st().viewPanel && !!at('view-front') && !at('view') && !!at('nav-frame'));
  await chip('view-ortho');
  step('Ortho turns orthographic on', st().ortho && st().view === null, JSON.stringify(st().cam));
  const sideViews = [['1', 'Front'], ['2', 'Back'], ['3', 'Left'], ['4', 'Right'], ['6', 'Bottom'], ['5', 'Top']];
  const seen = [];
  for (const [k, name] of sideViews) { await key(k); seen.push(st().view); }
  step('keys 1 to 6 snap to the side views', seen.join() === sideViews.map((v) => v[1]).join(), seen.join());
  const vTop = st().voxels;
  await click(640, 400);
  const vAdded = st().voxels;
  await key('z', cmd);
  step('a click from the top orthographic view adds a voxel, undo removes it', vAdded === vTop + 1 && same(bytes(), original), `${vTop} -> ${vAdded}`);
  await chip('view-iso');
  step('Iso: orthographic isometric', st().ortho && st().view === 'Isometric', `${st().view}`);
  await key('o');
  const oOff = !st().ortho;
  await key('o');
  step('O toggles orthographic', oOff && st().ortho);
  await key('k', cmd);
  for (const ch of 'front view') await key(ch);
  await key('Enter');
  step("Cmd-K 'Front view'", st().view === 'Front', `${st().view}`);
  await key('0');
  step('0 snaps to isometric', st().view === 'Isometric' && st().ortho);
  await chip('view-persp');
  step('Persp: back to perspective', !st().ortho && st().view === null);
  // Saved views: a click on an empty slot saves the view there as one undo step, a click on
  // it after the view moved brings the view back, Save then the slot saves over it, and undo
  // takes the saves back to the opened island.
  // cam is the target, yaw, pitch and distance: the yaw compared by its turn, as a slot keeps
  // it from 0 to a full turn.
  const turn = (d) => Math.abs(d - 2 * Math.PI * Math.round(d / (2 * Math.PI)));
  const sameCam = (a, b) => a.every((v, i) => (i === 3 ? turn(v - b[i]) : Math.abs(v - b[i])) < 1e-3 * (1 + Math.abs(v)));
  const camInSlot = st().cam;
  await chip('view-slot-2');
  const slotTwoFull = st().savedViews.join() === '2' && (st().toast || '').startsWith('Saved the view as view 2');
  await key('1');
  const viewLeftSlot = !sameCam(st().cam, camInSlot);
  await chip('view-slot-2');
  step('a click on empty slot 2 saves the view, and after a side view it brings the view back', slotTwoFull && viewLeftSlot && sameCam(st().cam, camInSlot) && st().view === null, `${st().savedViews} ${st().cam} ${camInSlot}`);
  await key('3');
  const camFromLeft = st().cam;
  await chip('view-save');
  const saveViewArmed = st().saveViewPick;
  await chip('view-slot-2');
  await key('0');
  await chip('view-slot-2');
  step('Save then slot 2 saves the view over it', saveViewArmed && !st().saveViewPick && sameCam(st().cam, camFromLeft) && st().savedViews.join() === '2', `${st().cam} ${camFromLeft}`);
  // Undo gives slot 2 its first view back, which puts the camera back for the steps after.
  await key('z', cmd);
  await chip('view-slot-2');
  const firstBack = sameCam(st().cam, camInSlot) && st().savedViews.join() === '2';
  await key('z', cmd);
  step('undo takes both saves back: no saved view, the island as opened, and the first view back on the way', firstBack && st().savedViews.length === 0 && same(bytes(), original), `${st().savedViews}`);
  await chip('view-persp');
  // Guides: grid, ground and bounds on by default; the flyout, G and Cmd-K toggle them.
  step('the grid, ground and bounds show by default', st().guides.join() === 'true,true,true', JSON.stringify(st().guides));
  const guideFlips = [];
  for (const [n, i] of [['view-grid', 0], ['view-ground', 1], ['view-bounds', 2]]) {
    await chip(n);
    const off = !st().guides[i];
    await chip(n);
    guideFlips.push(off && st().guides[i]);
  }
  step("the flyout's Grid, Ground and Bounds buttons hide and show them", guideFlips.every(Boolean), guideFlips.join());
  await key('g');
  const gridOff = !st().guides[0];
  await key('g');
  step('G toggles the grid', gridOff && st().guides[0]);
  await key('k', cmd);
  for (const ch of 'show bounds') await key(ch);
  await key('Enter');
  const boundsOff = !st().guides[2];
  await key('k', cmd);
  for (const ch of 'show bounds') await key(ch);
  await key('Enter');
  step("Cmd-K 'Show bounds' hides and shows the bounds", boundsOff && st().guides[2]);
  await key('Escape');
  step('Escape closes the View flyout', !st().viewPanel);

  // World mode: the island is one object, so Tab shows the same voxels as the world and back.
  const m0 = st();
  await key('Tab');
  const inWorld = st();
  await key('Tab');
  step('Tab shows the world and goes back to the model',
    m0.mode === 'object' && inWorld.mode === 'world' && inWorld.voxels === m0.voxels && st().mode === 'object',
    `${m0.mode} ${inWorld.mode} ${st().mode}`);
  await key('k', cmd);
  for (const ch of 'world mode') await key(ch);
  await key('Enter');
  const cmdWorld = st().mode;
  await key('Tab');
  step("Cmd-K 'World mode / edit model'; switching adds no undo step",
    cmdWorld === 'world' && st().mode === 'object' && st().undo === m0.undo);
  await key('.');

  // Camera.
  let a = st();
  await drag(mx, my, mx + 80, my + 30, 2);
  s = st();
  step('right-drag orbits', camMoved(a, s) && s.voxels === s0.voxels && near(s.cam[0], a.cam[0]));
  a = s;
  await drag(mx, my, mx + 60, my, 2, { shiftKey: true });
  s = st();
  step('Shift+right-drag pans', !near(s.cam[0], a.cam[0]) || !near(s.cam[2], a.cam[2]));
  a = s;
  await drag(mx, my, mx, my + 60, 1);
  s = st();
  step('middle-drag pans', camMoved(a, s) && near(s.cam[3], a.cam[3]));
  a = s;
  c.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
  await frames();
  const spaceHints = st().cameraHints;
  await drag(mx, my, mx - 70, my, 0);
  c.dispatchEvent(new KeyboardEvent('keyup', { key: ' ', bubbles: true }));
  await frames();
  s = st();
  step('Space+left-drag pans without editing, as in MagicaVoxel', camMoved(a, s) && near(s.cam[3], a.cam[3]) && s.voxels === s0.voxels);
  step('holding Space shows the camera moves in the hint bar', spaceHints && !s.cameraHints);
  a = s;
  ptr('pointermove', mx, my); await frames();
  const wheel = new WheelEvent('wheel', { clientX: mx, clientY: my, deltaY: -240, bubbles: true, cancelable: true });
  c.dispatchEvent(wheel);
  await frames();
  s = st();
  step('wheel zooms in', s.cam[5] < a.cam[5] && wheel.defaultPrevented, `${a.cam[5]} -> ${s.cam[5]}`);
  // A chord: left pressed and released during a right-drag arrives as pointermoves.
  a = st();
  ptr('pointermove', mx, my); await frames();
  ptr('pointerdown', mx, my, 2); await frames();
  buttons |= 1;
  ptr('pointermove', mx + 10, my, 0); await frames();
  buttons &= ~2;
  ptr('pointermove', mx + 20, my, 2); await frames();
  ptr('pointerup', mx + 20, my, 0); await frames();
  const afterChord = st();
  ptr('pointermove', mx + 80, my + 40); await frames();
  s = st();
  step('a chorded click during orbit neither edits nor sticks', s.voxels === s0.voxels && !camMoved(afterChord, s), JSON.stringify(s));
  // A trackpad pinch arrives as a wheel with Ctrl held: it zooms the view, not the page.
  a = st();
  const pinch = new WheelEvent('wheel', { clientX: mx, clientY: my, deltaY: -30, ctrlKey: true, bubbles: true, cancelable: true });
  c.dispatchEvent(pinch);
  await frames();
  step('a trackpad pinch zooms in', st().cam[5] < a.cam[5] && pinch.defaultPrevented, `${a.cam[5]} -> ${st().cam[5]}`);
  // Pan far and zoom far out, as lost the scene before: the orbit point stays inside the
  // model's bounds, the distance stops at a limit, and the bounds stay in view.
  for (let i = 0; i < 4; i++) {
    await drag(mx, my, mx + 600, my + 300, 1);
    ptr('pointermove', 100, 120); await frames();
    for (let k = 0; k < 10; k++) c.dispatchEvent(new WheelEvent('wheel', { clientX: 100, clientY: 120, deltaY: 400, bubbles: true, cancelable: true }));
    await frames();
    await drag(mx, my, mx - 500, my + 400, 2, { shiftKey: true });
  }
  s = st();
  const inBounds = s.cam.slice(0, 3).every((v, i) => v >= -1e-3 && v <= s.bounds[i] + 1); // a voxel past the bounds counts, as in the box the camera keeps to
  step('panning keeps the orbit point inside the model\'s bounds', inBounds && s.voxels === s0.voxels, JSON.stringify([s.cam, s.bounds]));
  for (let k = 0; k < 10; k++) c.dispatchEvent(new WheelEvent('wheel', { clientX: mx, clientY: my, deltaY: 400, bubbles: true, cancelable: true }));
  await frames();
  const z = st();
  step('zooming out stops at a limit and keeps the scene in view', near(z.cam[5], s.cam[5]) && z.inView[0] > 0.999 && z.inView[1] > 0.15, JSON.stringify([z.inView, s.cam[5], z.cam[5]]));
  a = s;
  await key('.');
  s = st();
  step('. frames the scene, keeping the angle', s.inView[0] > 0.999 && s.inView[1] > 0.6 && near(s.cam[3], a.cam[3]), JSON.stringify([s.inView, s.cam]));
  step('Home is kept from the browser', await key('Home'));
  s = st();
  step('Home resets the camera', s.cam.every((v, i) => near(v, s0.cam[i])) && !s.ortho, `${s.cam} vs ${s0.cam}`);

  // The camera bar above the render corner: no zoom buttons (the wheel, a pinch and Cmd-= zoom).
  a = st();
  step('the camera bar has no zoom buttons', !at('nav-zoom-in') && !at('nav-zoom-out') && !!at('nav-frame') && !!at('nav-reset'));
  const plusKept = await key('=', cmd);
  const zkey = st().cam[5];
  await key('-', cmd);
  step('Cmd-= and Cmd-- zoom, kept from the browser', plusKept && zkey < a.cam[5] * 0.8 && Math.abs(st().cam[5] - a.cam[5]) < 1e-2 && st().brushSize === a.brushSize);
  await chip('nav-proj');
  const barOrtho = st().ortho;
  await chip('nav-proj');
  step('the camera bar toggles orthographic', barOrtho && !st().ortho);
  await chip('nav-views');
  await chip('view-top');
  step('the camera bar opens the views beside it', st().viewPanel && st().view === 'Top', JSON.stringify(st().view));
  await key('Escape');
  await drag(mx, my, mx + 900, my - 200, 1);
  await chip('nav-frame');
  s = st();
  step('the camera bar frames the scene', s.inView[0] > 0.999 && s.inView[1] > 0.6 && s.view === 'Top', JSON.stringify(s.inView));
  await chip('nav-reset');
  step('the camera bar resets the camera', st().cam.every((v, i) => near(v, s0.cam[i])), `${st().cam}`);
  // X-click: orbit around the voxel clicked, without an edit.
  a = st();
  c.dispatchEvent(new KeyboardEvent('keydown', { key: 'x', bubbles: true }));
  await frames();
  await click(mx + 120, my + 40);
  c.dispatchEvent(new KeyboardEvent('keyup', { key: 'x', bubbles: true }));
  await frames();
  s = st();
  step('X-click orbits around the voxel clicked, without editing', camMoved(a, s) && s.voxels === s0.voxels, JSON.stringify(s.cam));
  await key('Home');

  // Cmd-K.
  step('Cmd-K is kept from the browser', await key('k', cmd));
  step('Cmd-K opens the command list', st().cmdk);
  for (const ch of 'box') await key(ch);
  await key('Enter');
  s = st();
  step('typing a command and Enter runs it', !s.cmdk && s.shape === 'Box', JSON.stringify(s));
  await key('k', cmd);
  await key('Escape');
  step('Escape closes the command list', !st().cmdk);
  // Terminal agents: the panel says to run vxr pair and takes the bridge's code (crates/vxr-web/check
  // pairs it with a real one after this script). Here nothing listens on its port.
  await key('k', cmd);
  for (const ch of 'terminal agents') await key(ch);
  await key('Enter');
  s = st();
  step('Cmd-K Terminal agents opens the Agents tab: the pair command and the code field', s.agents.panel && s.agents.available && s.agents.web && !s.agents.allowed && ['agents-copy', 'agents-code'].every((h) => window.vxr.hit(h).length === 2) && window.vxr.hit('agents-disconnect').length === 0, JSON.stringify(s.agents));
  // The panel's copy button puts its command on the system clipboard (egui's CopyText, which the
  // page writes after the frame the click drew).
  const written = [];
  const writeText = navigator.clipboard?.writeText;
  if (navigator.clipboard) navigator.clipboard.writeText = (t) => (written.push(t), Promise.resolve());
  await click(...window.vxr.hit('agents-copy'));
  await frames(5);
  step('the copy button puts `vxr pair claude` on the clipboard', written.length === 1 && written[0] === 'vxr pair claude', JSON.stringify(written));
  // A finger's tap does too, and inside the pointerup itself (Safari and touch browsers drop a
  // write made later): nothing waits for a frame between the event and the write.
  {
    const c = document.querySelector('canvas');
    const fire = (type, x, y) => c.dispatchEvent(new PointerEvent(type, {
      clientX: x, clientY: y, pointerId: 77, pointerType: 'touch', isPrimary: true, bubbles: true, cancelable: true,
    }));
    // The first finger switches to the touch layout, which moves the panel: a tap to get there,
    // then the one that counts.
    const [tx, ty] = window.vxr.hit('agents-copy');
    fire('pointerdown', tx, ty);
    await frames(2);
    fire('pointerup', tx, ty);
    await frames(3);
    const [ux, uy] = window.vxr.hit('agents-copy');
    fire('pointerdown', ux, uy);
    await frames(2);
    const before = written.length;
    fire('pointerup', ux, uy);
    const sync = written.length === before + 1 && written[before] === 'vxr pair claude';
    await frames(3);
    step('a finger tap on the copy button writes the clipboard inside the pointerup', sync, JSON.stringify(written));
    // A mouse press brings the mouse layout back for the steps that follow.
    await click(...window.vxr.hit('agents-copy'));
    await frames(3);
  }
  if (navigator.clipboard && writeText) navigator.clipboard.writeText = writeText;
  await click(...window.vxr.hit('agents-code'));
  for (const ch of 'k7u') await key(ch);
  s = st();
  step('the code field upper-cases what is typed and refuses a character no code has', s.agents.code === 'K7' && !s.agents.connecting, JSON.stringify(s.agents));
  for (const ch of 'qf-3mxp') await key(ch);
  for (let i = 0; i < 100 && !/Nothing answered/.test(st().agents.error ?? ''); i++) await frames(3);
  s = st();
  step('the eighth character connects; with nothing on its port the step turns red and says to run vxr bridge', !s.agents.allowed && !s.agents.connecting && s.agents.fail === 'Nothing' && /Nothing answered on 127\.0\.0\.1:41723: run vxr bridge/.test(s.agents.error) && window.vxr.hit('agents-retry').length === 2, JSON.stringify(s.agents));
  await click(...window.vxr.hit('agents-retry'));
  await frames(3);
  s = st();
  step('Try again clears the error and the code', !s.agents.fail && !s.agents.error && s.agents.code === '', JSON.stringify(s.agents));
  await key('Escape');
  if (st().agents.panel) await key('Escape');
  step('Escape leaves the Agents tab', !st().agents.panel);
  // The panel is open on the chat: close it for what follows.
  if (JSON.parse(window.vxr.ai()).open) await key('j', cmd);
  await frames(2);
  await key('?', { shiftKey: true });
  step('? opens the command list', st().cmdk);
  await key('Escape');
  await click(1155, 34);
  step('the command button opens the command list', st().cmdk);
  await key('Escape');
  await key('v');

  // Help: the top bar button, F1 and Cmd-K Help open it, its tiles play their demos, search
  // filters them, Try closes it and picks the tool, and closed it marches nothing.
  {
    const h = () => st().help;
    step('Help starts closed, with a top bar button left of the theme button', !h().open && at('help') && window.vxr.hit_rect('help')[2] < window.vxr.hit_rect('theme')[0], JSON.stringify(h()));
    await clickAt('help');
    await frames(6);
    let s = h();
    step('the Help button opens Help with its tiles, each with an image', s.open && s.demos >= 10 && s.shown.length >= 4 && s.shown.every((t) => t.image) && ['add', 'orbit', 'box', 'select'].every((id) => at(`help-try-${id}`)), JSON.stringify(s));
    const [pl, pt, pr] = window.vxr.hit_rect('help-panel');
    step('Help is 384 points wide at the right, under the top bar', Math.abs(pr - pl - 384) < 1 && pr <= 1280 - 7 && pt > window.vxr.hit_rect('help')[3], JSON.stringify(window.vxr.hit_rect('help-panel')));
    let marched = 0;
    for (let i = 0; i < 600 && !h().shown.every((t) => t.loops >= 1); i++) { await frames(2); marched += h().marched; }
    s = h();
    step('every shown tile plays to its end and starts again', s.shown.every((t) => t.loops >= 1) && marched > 0, JSON.stringify(s));
    const before = JSON.stringify([st().tool, st().shape]);
    await clickAt('help-search');
    for (const ch of 'box') await key(ch);
    s = h();
    step('search filters the tiles, and typing in it picks no tool', s.query === 'box' && s.shown.length >= 1 && s.shown.length < 4 && s.shown.some((t) => t.id === 'box') && JSON.stringify([st().tool, st().shape]) === before, JSON.stringify([s, st().tool, st().shape]));
    await key('Escape');
    step('Escape in the search field closes Help', !h().open);
    const voxels = st().voxels;
    await key('F1');
    step('F1 opens Help again, keeping the search', h().open && h().query === 'box', JSON.stringify(h()));
    await clickAt('help-search');
    await key('a', cmd);
    await key('Backspace');
    await frames(3);
    step('clearing the search shows every tile again, and edits no voxels', h().query === '' && h().shown.length >= 4 && st().voxels === voxels, JSON.stringify([h(), st().voxels, voxels]));
    await clickAt('help-try-box');
    s = st();
    step("Box's Try closes Help and picks Add with the box brush", !s.help.open && s.tool === 'Add' && s.shape === 'Box' && s.help.tried === 'box', JSON.stringify([s.help, s.tool, s.shape]));
    await key('F1');
    step('F1 toggles Help', h().open);
    await key('F1');
    step('F1 closes Help again', !h().open);
    await key('k', cmd);
    for (const ch of 'help') await key(ch);
    await key('Enter');
    step('Cmd-K Help opens Help', h().open && !st().cmdk);
    await clickAt('help-shortcuts');
    step("Help's Keyboard shortcuts row opens the command list", st().cmdk && h().open);
    await key('Escape');
    await clickAt('help-close');
    await frames(3);
    s = h();
    step('its close button closes it, and closed it marches nothing', !s.open && s.marched === 0 && s.shown.length === 0, JSON.stringify(s));
    await key('v');
  }

  // Palette editing, clicking the drawn UI where the editor says each part is.
  const col = (slot) => Array.from(window.vxr.color(slot));
  let used = 1;
  for (let i = 1; i < 256; i++) if (col(i)[4] > col(used)[4]) used = i;
  while (st().slot > used) await key('[');
  while (st().slot < used) await key(']');
  await frames();
  step('the palette is closed by default', !st().paletteOpen && !at('palette'));
  await clickAt('rail-color');
  {
    const [cl, ct, cr] = window.vxr.hit_rect('rail-color');
    const [pl, pt] = window.vxr.hit_rect('palette');
    step("the rail's colour button opens the palette beside the rail", st().paletteOpen && pl > cr && pl - cr < 20 && pt <= ct, JSON.stringify([window.vxr.hit_rect('rail-color'), window.vxr.hit_rect('palette')]));
  }
  step('the Edit button opens the color editor', (await clickAt('edit-color')) && st().colorEdit, JSON.stringify(st()));
  {
    const [, pt, pr] = window.vxr.hit_rect('palette');
    const [el, et] = window.vxr.hit_rect('color-edit');
    step('the color editor opens beside the palette', Math.abs(el - pr - 8) < 1 && et <= pt + 1, JSON.stringify([window.vxr.hit_rect('palette'), window.vxr.hit_rect('color-edit')]));
    // Read the hint row once the editor is open and its layout has held still for a couple of frames.
    for (let i = 0, last = '', same = 0; i < 60 && same < 2; i++) {
      await frames(1);
      const now = JSON.stringify([st().colorEdit, window.vxr.hit_rect('color-edit'), window.vxr.hit_rect('hint')]);
      same = st().colorEdit && now === last ? same + 1 : 0;
      last = now;
    }
    const hint = window.vxr.hit_rect('hint');
    const clear = (a, b) => !b || !b.length || a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
    step('the hint bar keeps clear of the palette and the color editor', clear(window.vxr.hit_rect('color-edit'), hint) && clear(window.vxr.hit_rect('palette'), hint), JSON.stringify(hint));
  }
  const c0 = col(used);
  const sv = at('sv');
  await drag(sv[0] - 80, sv[1] - 50, sv[0] + 30, sv[1] + 10);
  let c1 = col(used);
  step('dragging in the color square recolors every voxel of the slot', c1.slice(0, 3).join() !== c0.slice(0, 3).join() && c1[4] === c0[4] && st().voxels === s0.voxels, `${c0} -> ${c1}`);
  await key('z', cmd);
  step('one undo returns the color from before the drag', col(used).join() === c0.join(), `${col(used)}`);
  await typeInto('field-hex', '#ff8800');
  step('the hex field sets the color', col(used).slice(0, 3).join() === '255,136,0', `${col(used)}`);
  await typeInto('field-b', '64');
  step('the B field sets one channel', col(used).slice(0, 3).join() === '255,136,64', `${col(used)}`);
  await key('z', cmd);
  await key('z', cmd);
  step('each field edit is one undo step', col(used).join() === c0.join(), `${col(used)}`);
  let free = 1;
  while (col(free)[4] > 0) free++;
  const f0 = col(free);
  await clickAt('swap');
  step('Swap with… arms the next swatch click', st().slotOp.includes('Swap'), st().slotOp);
  await clickAt(`sw${free}`);
  step('swap trades the colors and moves the voxels', col(free).join() === c0.join() && col(used)[4] === 0 && col(used).slice(0, 3).join() === f0.slice(0, 3).join() && st().slot === free, `${col(free)} ${col(used)}`);
  await key('z', cmd);
  step('one undo reverts the swap', col(used).join() === c0.join());
  while (st().slot > used) await key('[');
  while (st().slot < used) await key(']');
  await clickAt('copy');
  await clickAt(`sw${free + 1}`);
  step('copy gives another slot the color', col(free + 1).slice(0, 3).join() === c0.slice(0, 3).join(), `${col(free + 1)}`);
  await key('z', cmd);
  while (st().slot > used) await key('[');
  while (st().slot < used) await key(']');
  await clickAt('replace');
  const replaceArmed = st().slotOp;
  await clickAt(`sw${free}`);
  const replaceToast = st().toast;
  const replaced = col(free)[4] === c0[4] && col(used)[4] === 0 && col(used).slice(0, 3).join() === c0.slice(0, 3).join() && col(free).slice(0, 3).join() === f0.slice(0, 3).join();
  await key('z', cmd);
  step('Replace… gives the color\'s voxels the clicked slot, no color changes, one undo', replaceArmed.includes('Replace') && replaced && replaceToast === `Replaced slot ${used} with slot ${free}: ${c0[4]} voxels` && col(used).join() === c0.join(), JSON.stringify([replaceArmed, replaceToast, col(used), col(free)]));
  while (st().slot > used) await key('[');
  while (st().slot < used) await key(']');
  const beforeRemove = st().voxels;
  await clickAt('remove-color');
  const removeToast = st().toast;
  const removed = col(used)[4] === 0 && st().voxels === beforeRemove - c0[4];
  await key('z', cmd);
  step('Remove erases every voxel of the color, one undo', removed && removeToast === `Removed slot ${used}: ${c0[4]} voxels` && st().voxels === beforeRemove, JSON.stringify([removeToast, col(used), st().voxels, st().selected]));
  {
    // The group edit: Shift-click a second swatch, then the Hue slider turns both colours.
    while (st().slot > used) await key('[');
    while (st().slot < used) await key(']');
    let other = 1;
    while (other === used || col(other)[4] === 0 || !at(`sw${other}`)) other++;
    const o0 = col(other);
    const sw = at(`sw${other}`);
    ptr('pointermove', sw[0], sw[1], 0, { shiftKey: true }); await frames();
    ptr('pointerdown', sw[0], sw[1], 0, { shiftKey: true }); await frames();
    ptr('pointerup', sw[0], sw[1], 0, { shiftKey: true }); await frames(3);
    const picked = st().colors;
    const hr = window.vxr.hit_rect('group-hue');
    step('Shift-click a swatch selects it with the current one and the editor edits both', JSON.stringify(picked) === JSON.stringify([used, other]) && hr.length === 4 && !at('sv'), JSON.stringify([picked, hr]));
    const y = (hr[1] + hr[3]) / 2;
    await drag((hr[0] + hr[2]) / 2, y, hr[0] + 1 + ((hr[2] - hr[0] - 2) * 5) / 6, y);
    const turn = (c) => [c[2], c[0], c[1], c[3], c[4]].join();
    const turned = col(used).join() === turn(c0) && col(other).join() === turn(o0);
    const mid = [col(used), col(other)];
    await key('z', cmd);
    await frames(2);
    step('the Hue slider at +120 turns both colors, no voxel changes, one undo', turned && col(used).join() === c0.join() && col(other).join() === o0.join(), JSON.stringify([c0, o0, mid]));
    await clickAt(`sw${used}`);
    step('a plain click on a swatch ends the selection', st().colors.length === 0 && st().slot === used && !!at('sv'), JSON.stringify(st().colors));
    await key('k', cmd);
    for (const ch of 'select used colors') await key(ch);
    await key('Enter');
    await frames(2);
    const all = st().colors;
    let inUse = 0;
    for (let i = 1; i < 256; i++) if (col(i)[4] > 0) inUse++;
    step('Cmd-K Select used colors selects every color in the model', all.length === inUse && inUse > 1 && st().toast === `Selected the ${inUse} colors in the model`, JSON.stringify([all, inUse, st().toast]));
    await clickAt(`sw${used}`);
    // Sort palette: the slots trade colors, every color keeps its voxels, the current color stays current.
    const pal = () => { const p = []; for (let i = 1; i < 256; i++) p.push(col(i).join()); return p; };
    const [pal0, voxels0] = [pal(), st().voxels];
    await key('k', cmd);
    for (const ch of 'sort palette by hue') await key(ch);
    await key('Enter');
    await frames(2);
    const pal1 = pal();
    const movedSlots = pal1.filter((c, i) => c !== pal0[i]).length;
    step('Cmd-K Sort palette by hue reorders the slots: every color keeps its voxels and the current color stays current',
      movedSlots > 0 && pal1.slice().sort().join('|') === pal0.slice().sort().join('|') && st().voxels === voxels0
        && col(st().slot).join() === c0.join() && /^Sorted the palette by hue \(\d+ slots moved\)$/.test(st().toast || ''),
      JSON.stringify([movedSlots, st().slot, st().toast]));
    await key('z', cmd);
    await frames(2);
    step('one undo gives the palette its order back', pal().join('|') === pal0.join('|'));
    await clickAt(`sw${used}`);
  }
  step('the palette shows the colors in use, not an unused slot', !!at(`sw${used}`) && !at(`sw${free}`));
  await clickAt('palette-all');
  step('its All button shows every slot', !!at(`sw${free}`));
  const [a1, b1] = [at(`sw${used}`), at(`sw${free}`)];
  await drag(a1[0], a1[1], b1[0], b1[1], 0, { ctrlKey: true });
  step('Ctrl-drag a swatch onto another swaps them', col(free).join() === c0.join(), `${col(free)}`);
  await key('z', cmd);
  await key('Escape');
  step('Escape closes the color editor', !st().colorEdit);
  await key('k', cmd);
  for (const ch of 'edit color') await key(ch);
  await key('Enter');
  step('Cmd-K "Edit color" opens it', st().colorEdit);
  await key('Escape');
  await key('Escape');
  step('Escape then closes the palette', !st().paletteOpen && !at('palette'));
  await key('k', cmd);
  for (const ch of 'show palette') await key(ch);
  await key('Enter');
  step('Cmd-K "Show palette" opens it', st().paletteOpen && !!at('palette'));
  {
    const box = (n) => window.vxr.hit_rect(n);
    const apart = (a, b) => a.length === 4 && b.length === 4 && (a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1]);
    const shown = (r) => r.length === 4 && r[1] >= 0 && r[3] <= window.innerHeight;
    await key('m');
    step('with mirror on the palette opens clear of the axes flyout', st().mirror && apart(box('palette'), box('axes')) && shown(box('palette')), JSON.stringify([box('palette'), box('axes')]));
    await key('m');
    const tool = st().tool;
    await key('s');
    step('with the Select tool the palette opens clear of the selection flyout', apart(box('palette'), box('selection')) && shown(box('palette')), JSON.stringify([box('palette'), box('selection')]));
    await key({ Add: 'a', Erase: 'e', Paint: 'p', Pick: 'i', Select: 's' }[tool]);
  }
  await clickAt('rail-color');
  step("the rail's colour button closes it", !st().paletteOpen);
  step('undoing every palette edit gives back the file', same(bytes(), original));
  await key('v');

  // The live render corner: on screen, sampling, an edit resets only nearby pixels, Cmd-K hides it.
  {
    const r0 = st().render;
    step('the render corner is on screen', r0.shown && window.vxr.hit('render').length === 2, JSON.stringify(r0));
    let r = r0;
    for (let i = 0; i < 300 && r.spp < 8; i++) { await frames(1); r = st().render; }
    step('the render corner path traces samples', r.spp >= 8 && r.rows > 0, `${JSON.stringify(r)} (GPU timestamps: ${r.timestamps})`);
    await key('v');
    await key('a');
    await click(mx, my);
    await frames(2);
    const r1 = st().render;
    step('an edit resets only nearby pixels of the render', r1.restarts === r.restarts && r1.rows > 0, `${JSON.stringify(r)} -> ${JSON.stringify(r1)}`);
    await key('z', cmd);
    await key('k', cmd);
    for (const ch of 'render preview') await key(ch);
    await key('Enter');
    await frames(2);
    step('Cmd-K hides the render corner', !st().render.shown && window.vxr.hit('render').length === 0, JSON.stringify(st().render));
    await key('k', cmd);
    for (const ch of 'render preview') await key(ch);
    await key('Enter');
    await frames(2);
    step('and shows it again', st().render.shown);

    // The full render view: a click on the corner swaps the path-traced image into the whole
    // view at one pixel per point; its chip, Cmd-K and Escape swap it back.
    {
      const corner = window.vxr.hit('render');
      await click(corner[0], corner[1]);
      await frames(2);
      const full = st().render;
      const fill = window.vxr.hit('render');
      const want = [Math.round(st().size[0] / st().ppp), Math.round(st().size[1] / st().ppp)];
      step('a click on the corner fills the view', full.full && full.size[0] === want[0] && full.size[1] === want[1] && Math.abs(fill[0] - want[0] / 2) <= 1 && Math.abs(fill[1] - want[1] / 2) <= 1, JSON.stringify({ full, want, fill }));
      // Orbiting it shows the whole new view on every frame, never part old view and part new,
      // then orbits back to where it was.
      {
        const r0 = st().render;
        const seen = [];
        const gaps = [];
        ptr('pointermove', mx, my, 2); await frames();
        ptr('pointerdown', mx, my, 2); await frames();
        for (let i = 1; i <= 12; i++) {
          const t0 = performance.now();
          ptr('pointermove', mx + 6 * i, my, 2);
          await frames(1);
          gaps.push(performance.now() - t0);
          seen.push(st().render.current);
        }
        for (let i = 11; i >= 0; i--) {
          ptr('pointermove', mx + 6 * i, my, 2);
          await frames(1);
        }
        ptr('pointerup', mx, my, 2); await frames();
        const r1 = st().render;
        const median = gaps.sort((x, y) => x - y)[gaps.length >> 1].toFixed(1);
        step(`orbiting the full render view shows only the new view on every frame (${median} ms a frame)`, r1.restarts >= r0.restarts + 12 && seen.every((v) => v === 1), JSON.stringify({ seen, r0, r1 }));
      }
      for (let i = 0; i < 300 && st().render.spp < 4; i++) await frames(1);
      step('the full view converges', st().render.spp >= 4, JSON.stringify(st().render));
      const chip = window.vxr.hit('render-full');
      await click(chip[0], chip[1]);
      await frames(2);
      step('its chip swaps back to the 640x360 corner', !st().render.full && st().render.size[0] === 640 && st().render.size[1] === 360, JSON.stringify(st().render));
      await key('k', cmd);
      for (const ch of 'full render') await key(ch);
      await key('Enter');
      await frames(2);
      const on = st().render.full;
      await key('Escape');
      await frames(2);
      step('Cmd-K Full render view fills the view and Escape swaps back', on && !st().render.full && st().render.size[0] === 640, JSON.stringify(st().render));
    }

    // The Render panel: R opens it, the sliders and buttons reach the path tracer, Export PNG
    // downloads a PNG at the chosen size, Escape closes it.
    const hit = (name) => { const h = window.vxr.hit(name); return h.length ? h : null; };
    await key('r');
    step('R opens the Render panel', st().render.panel && !!hit('rs-export'), JSON.stringify(st().render));
    const ex = hit('rs-exposure');
    await drag(ex[0], ex[1], ex[0] - 120, ex[1]);
    step('the exposure slider sets -3 EV', Math.abs(st().render.exposure - 0.125) < 1e-3, JSON.stringify(st().render));
    await click(ex[0], ex[1]);
    const restarts = st().render.restarts;
    const ga = hit('rs-gamma');
    await drag(ga[0], ga[1], ga[0] + 120, ga[1]);
    const vi = hit('rs-vignette');
    await drag(vi[0], vi[1], vi[0] + 120, vi[1]);
    const post = st().render;
    step('the gamma and vignette sliders reach the preview without a restart', near(post.gamma, 3) && near(post.vignette, 1) && post.restarts === restarts, JSON.stringify(post));
    // The track is 206 points wide around the centre, so 2.2 (60% along) is 20.6 right of it.
    await click(ga[0] + 20.6, ga[1]);
    await drag(vi[0], vi[1], vi[0] - 120, vi[1]);
    step('and set back', Math.abs(st().render.gamma - 2.2) < 0.02 && st().render.vignette === 0, JSON.stringify(st().render));
    await click(...hit('rs-spp0'));
    await click(...hit('rs-size0'));
    step('Samples 64 stops the corner at 64 spp', st().render.maxSpp === 64, JSON.stringify(st().render));
    await click(...hit('rs-sky-backdrop'));
    const skyOn = st().render.sky;
    await click(...hit('rs-sky-backdrop'));
    step('the sky backdrop toggles', skyOn && !st().render.sky);
    const skyRestarts = st().render.restarts;
    await click(...hit('rs-physical-sky'));
    await frames(2);
    const phys = st().render;
    await click(...hit('rs-physical-sky'));
    step('the physical sky toggles and restarts the corner', phys.physicalSky && phys.restarts > skyRestarts && !st().render.physicalSky, JSON.stringify(phys));
    // Click to focus: the crosshair arms it, Escape cancels it, and a click on the island's
    // middle puts that voxel in focus with no edit.
    {
      await click(...hit('rs-focus-pick'));
      const armed = st().render.focusPick;
      await key('Escape');
      const cancelled = !st().render.focusPick && st().render.panel;
      await click(...hit('rs-focus-pick'));
      const voxels = st().voxels;
      await click(mx, my);
      await frames(2);
      const f = st().render;
      const toast = st().toast || '';
      step('the crosshair arms click to focus, Escape cancels it, a click on the island sets the focus with no edit', armed && cancelled && !f.focusPick && toast.startsWith(`Focus set to ${f.focus.toFixed(2)}× target`) && st().voxels === voxels, `${JSON.stringify(f)} ${toast}`);
    }
    const realUrl = URL.createObjectURL;
    const realA = HTMLAnchorElement.prototype.click;
    let png = null, pngName = null;
    URL.createObjectURL = (b) => { png = b; return realUrl.call(URL, b); };
    HTMLAnchorElement.prototype.click = function () { pngName = this.download; };
    try {
      await click(...hit('rs-export'));
      const exporting = st().render.export !== null;
      for (let i = 0; i < 3000 && !pngName; i++) await frames(1);
      const b = png && new Uint8Array(await png.arrayBuffer());
      const dv = b && new DataView(b.buffer);
      const ok = b && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47;
      const [w, h] = ok ? [dv.getUint32(16), dv.getUint32(20)] : [0, 0];
      step('Export PNG renders and downloads island-render.png at 1280x720', exporting && ok && pngName === 'island-render.png' && w === 1280 && h === 720, `${pngName} ${w}x${h} ${b && b.length} bytes`);
    } finally {
      URL.createObjectURL = realUrl;
      HTMLAnchorElement.prototype.click = realA;
    }
    // The turntable: 8 frames beside Export PNG download as one zip of numbered PNGs, and a
    // tab refuses a turntable too large to hold before it traces anything.
    {
      let blob = null, name = null;
      URL.createObjectURL = (b) => { blob = b; return realUrl.call(URL, b); };
      HTMLAnchorElement.prototype.click = function () { name = this.download; };
      try {
        await click(...hit('rs-frames0'));
        await click(...hit('rs-turntable'));
        await frames(2);
        const first = st().render.frame;
        const row = !hit('rs-turntable');
        for (let i = 0; i < 30000 && !name; i++) await frames(1);
        const files = blob ? unzip(new Uint8Array(await blob.arrayBuffer())) : {};
        // The animated file is last. The browser's own decoder reads it: 8 frames, half a
        // second each (a turn in 4 seconds), for ever, and its last frame is the last file.
        const turn = files['island-turntable/island.png'];
        delete files['island-turntable/island.png'];
        const names = Object.keys(files);
        let anim = 'no file';
        if (turn && names.length === 8) {
          const d = new ImageDecoder({ data: turn, type: 'image/png' });
          await d.tracks.ready;
          const t = d.tracks.selectedTrack;
          const px = async (dec, i) => {
            const { image } = await dec.decode({ frameIndex: i });
            const c = new OffscreenCanvas(image.displayWidth, image.displayHeight).getContext('2d');
            c.drawImage(image, 0, 0);
            const out = [image.duration, c.getImageData(0, 0, image.displayWidth, image.displayHeight).data];
            image.close();
            return out;
          };
          const [ms, last] = await px(d, 7);
          const [, file] = await px(new ImageDecoder({ data: files[names[7]], type: 'image/png' }), 0);
          anim = `${t.animated} ${t.frameCount} ${t.repetitionCount} ${ms} ${same(last, file)}`;
        }
        const want = [1, 2, 3, 4, 5, 6, 7, 8].map((i) => `island-turntable/island-0${i}.png`);
        const sized = names.every((n) => { const v = new DataView(files[n].buffer, files[n].byteOffset); return v.getUint32(0) === 0x89504e47 && v.getUint32(16) === 1280 && v.getUint32(20) === 720; });
        const differ = names.every((n, i) => names.every((m, j) => i === j || !same(files[n], files[m])));
        step('Turntable renders 8 frames and downloads island-turntable.zip: one folder of numbered 1280x720 PNGs and island.png, which the browser plays as those frames in a loop',
          first && first[0] === 1 && first[1] === 8 && row && name === 'island-turntable.zip' && names.join(',') === want.join(',') && sized && differ && anim === 'true 8 Infinity 500000 true'
            && st().toast === 'Downloaded island-turntable.zip (8 frames and the animation)' && st().render.export === null && !!hit('rs-turntable'),
          `${name} ${names} ${JSON.stringify(first)} ${st().toast} (animation: ${anim})`);
        name = null;
        const big = hit('rs-size3');
        await click(...big);
        await click(...hit('rs-frames3'));
        await click(...hit('rs-turntable'));
        await frames(2);
        const refused = st().toast;
        const idle = st().render.export === null;
        if (!idle) await click(...hit('rs-export'));
        step('64 frames of 4K are refused before any is traced, with what to pick', idle && refused === 'Could not export: 64 frames of 3840×2160 are too much to hold here: pick 16 frames or fewer, or a smaller size' && !name, refused);
        await click(...hit('rs-size0'));
        await click(...hit('rs-frames2'));
      } finally {
        URL.createObjectURL = realUrl;
        HTMLAnchorElement.prototype.click = realA;
      }
    }
    await click(...hit('rs-spp2'));
    await key('Escape');
    step('Escape closes the Render panel', !st().render.panel && st().render.maxSpp === 1024 && near(st().render.exposure, 1), JSON.stringify(st().render));
    step('the render steps leave the file as it was', same(bytes(), original));

    // The Export menu and the OBJ export: the top bar's Export button opens the menu, Escape
    // and a click outside close it, its Render PNG row opens the Render panel, and its OBJ row
    // and Cmd-K download island-obj.zip holding the .obj, .mtl and 256x1 palette .png.
    await click(...hit('scene-select'));
    await frames(14);
    step('the scene name opens the file menu with its Export section', st().fileMenu && !!hit('export-obj') && !!hit('export-render'));
    await key('Escape');
    const escaped = !st().fileMenu;
    await click(...hit('scene-select'));
    await frames(14);
    await click(1000, 34);
    step('Escape and a click outside close it', escaped && !st().fileMenu);
    await click(...hit('scene-select'));
    await frames(14);
    await click(...hit('export-render'));
    step('its Render PNG row opens the Render panel', st().render.panel && !st().fileMenu);
    await key('Escape');
    let zipBlob = null, zipName = null;
    URL.createObjectURL = (b) => { zipBlob = b; return realUrl.call(URL, b); };
    HTMLAnchorElement.prototype.click = function () { zipName = this.download; };
    try {
      await click(...hit('scene-select'));
    await frames(14);
      await click(...hit('export-obj'));
      await frames();
      const files = zipBlob ? unzip(new Uint8Array(await zipBlob.arrayBuffer())) : {};
      const text = (n) => (files[n] ? new TextDecoder().decode(files[n]) : '');
      const obj = text('island.obj');
      const quads = obj.split('\n').filter((l) => l.startsWith('f ')).length;
      const header = obj.match(/^# vxr OBJ export: (\d+) voxels, (\d+) quads/);
      const png = files['island.png'];
      const pv = png && new DataView(png.buffer, png.byteOffset);
      step('its OBJ row downloads island-obj.zip: island.obj, island.mtl and island.png',
        zipName === 'island-obj.zip' && Object.keys(files).join(',') === 'island.obj,island.mtl,island.png' && !st().fileMenu,
        `${zipName} ${Object.keys(files)}`);
      step('island.obj holds every voxel as greedy quads and names its .mtl, which names the 256x1 palette .png',
        header && +header[1] === st().voxels && +header[2] === quads && quads > 1000 && obj.includes('mtllib island.mtl')
          && text('island.mtl').includes('map_Kd island.png') && pv.getUint32(16) === 256 && pv.getUint32(20) === 1,
        `${header && header[0]} ${quads} faces, ${st().voxels} voxels`);
      zipName = null;
      await key('k', cmd);
      for (const ch of 'export obj') await key(ch);
      await key('Enter');
      await frames();
      step('Cmd-K Export OBJ downloads it too', zipName === 'island-obj.zip', `${zipName}`);
      // PNG slices: one PNG of every layer side by side, from the row and from Cmd-K.
      zipBlob = null; zipName = null;
      await click(...hit('scene-select'));
    await frames(14);
      await click(...hit('export-slices'));
      await frames();
      const b = st().bounds;
      const sl = zipBlob ? await slicePixels(zipBlob) : null;
      step('its PNG slices row downloads island-slices.png: every layer side by side, every voxel a pixel',
        zipName === 'island-slices.png' && !st().fileMenu && sl && sl.w === b[0] * b[1] && sl.h === b[2] && sl.filled === st().voxels,
        `${zipName} ${sl && `${sl.w}x${sl.h} ${sl.filled} pixels`} ${b} ${st().voxels} voxels`);
      zipName = null;
      await key('k', cmd);
      for (const ch of 'export png slices') await key(ch);
      await key('Enter');
      await frames();
      step('Cmd-K Export PNG slices downloads it too', zipName === 'island-slices.png', `${zipName}`);
      // Isometric sprite: one PNG of pixel art on a clear background, from the row and Cmd-K.
      zipBlob = null; zipName = null;
      await click(...hit('scene-select'));
      await frames(14);
      await click(...hit('export-sprite'));
      await frames();
      const sp = zipBlob ? await slicePixels(zipBlob) : null;
      step('its Isometric sprite row downloads island-sprite.png: pixel art the size of its box seen from the corner, on a clear background',
        zipName === 'island-sprite.png' && !st().fileMenu && sp && sp.w === 2 * (b[0] + b[2]) && sp.h === b[0] + b[2] + 2 * b[1] - 1
          && sp.filled > st().voxels / 100 && sp.filled < sp.w * sp.h * 0.9 && /sprite\.png \(\d+×\d+, transparent\)/.test(st().toast || ''),
        `${zipName} ${sp && `${sp.w}x${sp.h} ${sp.filled} pixels`} ${b} ${st().toast}`);
      zipName = null;
      await key('k', cmd);
      for (const ch of 'export isometric sprite') await key(ch);
      await key('Enter');
      await frames();
      step('Cmd-K Export isometric sprite downloads it too', zipName === 'island-sprite.png', `${zipName}`);
      // The palette, as a 256 by 1 image and as one rrggbb line per slot.
      zipBlob = null; zipName = null;
      await click(...hit('scene-select'));
      await frames(14);
      await click(...hit('export-palette-png'));
      await frames();
      const palettePng = zipBlob;
      const pp = zipBlob ? await slicePixels(zipBlob) : null;
      step('its Palette image row downloads island-palette.png, 256 by 1',
        zipName === 'island-palette.png' && !st().fileMenu && pp && pp.w === 256 && pp.h === 1 && /palette\.png \(256×1, slot 1 first\)$/.test(st().toast || ''),
        `${zipName} ${pp && `${pp.w}x${pp.h}`} ${st().toast}`);
      zipBlob = null; zipName = null;
      await click(...hit('scene-select'));
      await frames(14);
      await click(...hit('export-palette-hex'));
      await frames();
      const hexLines = zipBlob ? (await zipBlob.text()).split('\n') : [];
      const hexOf = (i) => Array.from(window.vxr.color(i)).slice(0, 3).map((v) => v.toString(16).padStart(2, '0')).join('');
      let onLine = 0;
      for (let i = 1; i < 256; i++) onLine += hexLines[i - 1] === hexOf(i);
      step('its Palette colors row downloads island-palette.hex: 255 lines, every slot on its line',
        zipName === 'island-palette.hex' && !st().fileMenu && hexLines.length === 256 && hexLines[255] === '' && onLine === 255,
        `${zipName} ${hexLines.length} lines, ${onLine} right, ${st().toast}`);
      zipName = null;
      await key('k', cmd);
      for (const ch of 'export palette as text') await key(ch);
      await key('Enter');
      await frames();
      step('Cmd-K Export palette as text downloads it too', zipName === 'island-palette.hex', `${zipName}`);
      // Import palette: the row opens the page's file picker, a text palette sets its slots,
      // the PNG exported above brings them back, and an image that is not a palette is refused.
      {
        let picker = null;
        const inputClick = HTMLInputElement.prototype.click;
        HTMLInputElement.prototype.click = function () { if (this.type === 'file') picker = this; else inputClick.call(this); };
        const give = async (name, body) => {
          const dt = new DataTransfer();
          dt.items.add(new File([body], name));
          picker.files = dt.files;
          picker.dispatchEvent(new Event('change'));
          await new Promise((r) => setTimeout(r, 50));
          await frames(3);
        };
        const first = () => [1, 2, 3].map((i) => hexOf(i)).join();
        const was = first();
        await click(...hit('scene-select'));
        await frames(14);
        await click(...hit('import-palette'));
        await frames();
        step('its Import Palette… row opens a file picker for .png, .hex and .gpl files',
          !!picker && picker.accept === '.png,.hex,.gpl,.txt' && !st().fileMenu, `${picker && picker.accept}`);
        if (picker) {
          await give('ramp.hex', '#FF0000\r\n00ff00\n0000ff\n');
          step('a .hex file of three colors sets slots 1 to 3',
            first() === 'ff0000,00ff00,0000ff' && st().toast === 'Imported 3 colors from ramp.hex into slots 1 to 3', `${first()} ${st().toast}`);
          const wide = document.createElement('canvas');
          wide.width = 300; wide.height = 1;
          wide.getContext('2d').fillRect(0, 0, 300, 1);
          await give('photo.png', await new Promise((r) => wide.toBlob(r, 'image/png')));
          step('an image of more than 256 pixels is refused and changes nothing',
            first() === 'ff0000,00ff00,0000ff' && (st().toast || '').startsWith('Could not import photo.png: the image is 300×1 pixels: a palette image has at most 256'), `${first()} ${st().toast}`);
          picker = null;
          await key('k', cmd);
          for (const ch of 'import palette') await key(ch);
          await key('Enter');
          await frames();
          const again = !!picker;
          if (picker && palettePng) await give('island-palette.png', palettePng);
          step('Cmd-K Import palette… asks too, and the exported palette PNG brings the colors back',
            again && first() === was && st().toast === 'Imported 255 colors from island-palette.png into slots 1 to 255', `${again} ${first()} ${st().toast}`);
          await key('z', cmd);
          await key('z', cmd);
          await frames();
          step('undo takes both imports back', first() === was, first());
        }
        HTMLInputElement.prototype.click = inputClick;
      }
      // Import image: the row opens a picker for PNGs, a small sign drawn on a canvas becomes
      // voxels with a toast, a file that is not a PNG is refused, Cmd-K asks too, undo takes it back.
      {
        let picker = null;
        const inputClick = HTMLInputElement.prototype.click;
        HTMLInputElement.prototype.click = function () { if (this.type === 'file') picker = this; else inputClick.call(this); };
        const hand = async (name, body) => {
          const dt = new DataTransfer();
          dt.items.add(new File([body], name));
          picker.files = dt.files;
          picker.dispatchEvent(new Event('change'));
          await new Promise((r) => setTimeout(r, 50));
          await frames(3);
        };
        const voxelsWas = st().voxels;
        await click(...hit('scene-select'));
        await frames(14);
        await click(...hit('import-image'));
        await frames();
        step('its Image as voxels… row opens a file picker for PNG images',
          !!picker && picker.accept === '.png,image/png' && !st().fileMenu, `${picker && picker.accept}`);
        if (picker) {
          await hand('photo.jpg', 'not a picture');
          step('a file that is not a PNG is refused and changes nothing',
            st().voxels === voxelsWas && (st().toast || '').startsWith('Could not import photo.jpg: it is not a PNG image'), `${st().voxels} ${st().toast}`);
          const sign = document.createElement('canvas');
          sign.width = 6; sign.height = 4;
          const g = sign.getContext('2d');
          g.fillStyle = '#c03020';
          g.fillRect(0, 0, 6, 4);
          g.clearRect(2, 1, 2, 2);
          picker = null;
          await key('k', cmd);
          for (const ch of 'import image') await key(ch);
          await key('Enter');
          await frames();
          const asked = !!picker;
          if (picker) await hand('sign.png', await new Promise((r) => sign.toBlob(r, 'image/png')));
          step('Cmd-K Import image… asks too, and a 6×4 sign with a 2×2 hole becomes 20 voxels in one color',
            asked && st().voxels === voxelsWas + 20 && (st().toast || '').startsWith('Imported sign.png (6×4) as 20 voxels in 1 color'), `${asked} ${st().voxels - voxelsWas} ${st().toast}`);
          await key('z', cmd);
          await frames();
          step('undo takes the image back', st().voxels === voxelsWas, `${st().voxels}`);
        }
        HTMLInputElement.prototype.click = inputClick;
      }
      // Only the selection: with one colour selected and the switch on, the slices and the
      // OBJ hold those voxels alone, under names of their own; switched off, the whole scene.
      const toolWas = st().tool;
      await key('s');
      await click(mx, my);
      await frames();
      const picked = st().selected;
      await click(...hit('scene-select'));
      await frames(14);
      await click(...hit('export-selection'));
      await frames(3);
      const stayed = st().fileMenu;
      zipBlob = null; zipName = null;
      await click(...hit('export-slices'));
      await frames();
      const part = zipBlob ? await slicePixels(zipBlob) : null;
      step('with a colour selected and Only the selection on, PNG slices downloads island-selection-slices.png: the selected voxels alone in their own box',
        stayed && picked > 0 && picked < st().voxels && zipName === 'island-selection-slices.png' && part && part.filled === picked
          && part.w * part.h <= b[0] * b[1] * b[2] && /selection-slices\.png \(the selection, \d+ layers/.test(st().toast || ''),
        `${zipName} ${part && `${part.w}x${part.h} ${part.filled} pixels`} ${picked} selected, ${st().toast}`);
      zipBlob = null; zipName = null;
      await click(...hit('scene-select'));
      await frames(14);
      await click(...hit('export-obj'));
      await frames();
      const partFiles = zipBlob ? unzip(new Uint8Array(await zipBlob.arrayBuffer())) : {};
      const partObj = partFiles['island-selection.obj'] ? new TextDecoder().decode(partFiles['island-selection.obj']) : '';
      const partHeader = partObj.match(/^# vxr OBJ export: (\d+) voxels, (\d+) quads/);
      step('and OBJ downloads island-selection-obj.zip holding only the selected voxels',
        zipName === 'island-selection-obj.zip' && Object.keys(partFiles).join(',') === 'island-selection.obj,island-selection.mtl,island-selection.png'
          && partHeader && +partHeader[1] === picked && partObj.includes('mtllib island-selection.mtl'),
        `${zipName} ${Object.keys(partFiles)} ${partHeader && partHeader[0]} ${picked} selected`);
      await click(...hit('scene-select'));
      await frames(14);
      await click(...hit('export-selection'));
      await frames(3);
      zipBlob = null; zipName = null;
      await click(...hit('export-slices'));
      await frames();
      const whole = zipBlob ? await slicePixels(zipBlob) : null;
      step('switched off, PNG slices is the whole scene again with the colour still selected',
        zipName === 'island-slices.png' && whole && whole.filled === st().voxels && picked > 0 && st().selected === picked,
        `${zipName} ${whole && whole.filled} ${st().selected}`);
      await key('Escape');
      const toolKey = { Add: 'a', Erase: 'e', Paint: 'p', Pick: 'i', Select: 's' }[toolWas];
      if (toolKey) await key(toolKey);
      await frames();
      step('Escape deselects and the tool is back', st().selected === 0 && st().tool === toolWas, `${st().selected} ${st().tool} ${toolWas}`);
      // Embed: the row puts the tag on the clipboard inside the click, traces the poster and
      // downloads island-embed.zip: a folder with the page, the scene as a brick scene file,
      // the 1280x800 poster and the viewer's files as the site serves them.
      zipBlob = null; zipName = null;
      const tags = [];
      const realWrite = navigator.clipboard?.writeText;
      if (navigator.clipboard) navigator.clipboard.writeText = (t) => (tags.push(t), Promise.resolve());
      try {
        await click(...hit('scene-select'));
        await frames(14);
        const row = !!hit('export-embed');
        await click(...hit('export-embed'));
        const tag = '<script src="voxel-scene.js" async></script>\n<voxel-scene src="island.vxrb" alt="island">\n  <img src="island.png" alt="">\n</voxel-scene>';
        step('its Embed row puts the tag on the clipboard inside the click', row && !st().fileMenu && tags.length === 1 && tags[0] === tag, JSON.stringify(tags));
        await frames(2);
        const tracing = st().render.export !== null;
        for (let i = 0; i < 6000 && !zipName; i++) await frames(1);
        const files = zipBlob ? unzip(new Uint8Array(await zipBlob.arrayBuffer())) : {};
        const at = (n) => files['island-embed/' + n];
        const names = Object.keys(files).join(',');
        const want = ['index.html', 'island.vxrb', 'island.png', 'voxel-scene.js', 'vxr_embed.js', 'vxr_embed_bg.wasm', 'licenses.txt'].map((n) => 'island-embed/' + n).join(',');
        step('Embed traces the poster and downloads island-embed.zip, one folder of six files', tracing && zipName === 'island-embed.zip' && names === want, `${zipName} ${names} ${st().toast}`);
        const served = await Promise.all(['voxel-scene.js', 'vxr_embed.js', 'vxr_embed_bg.wasm', 'licenses.txt'].map(async (n) => new Uint8Array(await (await fetch('embed/' + n)).arrayBuffer())));
        const viewer = ['voxel-scene.js', 'vxr_embed.js', 'vxr_embed_bg.wasm', 'licenses.txt'].every((n, i) => at(n) && same(at(n), served[i]));
        const wasm = at('vxr_embed_bg.wasm');
        step('the zip carries the viewer as the site serves it', viewer && wasm && wasm.length > 100000 && wasm[1] === 0x61 && wasm[2] === 0x73 && wasm[3] === 0x6d, `${wasm && wasm.length} bytes of wasm`);
        const page = at('index.html') ? new TextDecoder().decode(at('index.html')) : '';
        const scene = at('island.vxrb');
        const poster = at('island.png');
        const pv = poster && new DataView(poster.buffer, poster.byteOffset);
        step('with a page showing the tag, the scene as a brick scene file and a 1280x800 poster',
          page.includes('<voxel-scene src="island.vxrb" alt="island">') && page.includes('<img src="island.png" alt="">')
            && scene && String.fromCharCode(...scene.slice(0, 4)) === 'VXRB' && scene.length > 10000
            && pv && pv.getUint32(16) === 1280 && pv.getUint32(20) === 800,
          `${scene && scene.length} bytes of scene, poster ${pv && pv.getUint32(16)}x${pv && pv.getUint32(20)}`);
        // Hand the folder to the check's server, which serves it back as a plain host would:
        // crates/vxr-web/check opens its index.html next (check-embed.js).
        const kept = await Promise.all(Object.keys(files).map(async (n) => (await fetch('/__embed/' + n, { method: 'PUT', body: files[n] })).status));
        step('the check keeps the folder to open its page', kept.length === 7 && kept.every((k) => k === 204), JSON.stringify(kept));
        zipName = null;
        tags.length = 0;
        await key('k', cmd);
        for (const ch of 'embed') await key(ch);
        await key('Enter');
        for (let i = 0; i < 6000 && !zipName; i++) await frames(1);
        step('Cmd-K Embed copies the tag and downloads it too', zipName === 'island-embed.zip' && tags.length === 1 && tags[0] === tag, `${zipName} ${JSON.stringify(tags)}`);
      } finally {
        if (navigator.clipboard && realWrite) navigator.clipboard.writeText = realWrite;
      }
    } finally {
      URL.createObjectURL = realUrl;
      HTMLAnchorElement.prototype.click = realA;
    }
    step('the export steps leave the file as it was', same(bytes(), original));

    // Themes: System follows the page's light or dark setting, the top bar's theme button
    // opens the Theme menu, a row picks a theme and the page keeps it in localStorage, and
    // Cmd-K picks one too.
    const darkPage = matchMedia('(prefers-color-scheme: dark)').matches;
    const kept = () => { try { return localStorage.getItem('vxr-theme'); } catch { return 'no storage'; } };
    step('the theme is System, which follows the page', st().theme === 'system' && st().themeShown === (darkPage ? 'Neutral' : 'Paper'),
      `${st().theme} ${st().themeShown} dark ${darkPage}`);
    window.vxr.set_system_dark(!darkPage);
    await frames();
    step('and turns over when the system does', st().themeShown === (darkPage ? 'Paper' : 'Neutral'), st().themeShown);
    window.vxr.set_system_dark(darkPage);
    await click(...hit('theme'));
    step('the theme button opens the Theme menu with every theme',
      st().themeMenu && ['system', 'neutral', 'paper', 'gruvbox', 'tokyo-night', 'kanagawa', 'nord'].every((id) => !!hit('theme-' + id)));
    await click(...hit('theme-nord'));
    await frames();
    step('its Nord row picks Nord and the page keeps it', st().theme === 'nord' && st().themeShown === 'Nord' && kept() === 'nord',
      `${st().theme} ${kept()}`);
    await key('Escape');
    step('Escape closes the menu', !st().themeMenu);
    await key('k', cmd);
    for (const ch of 'theme: system') await key(ch);
    await key('Enter');
    await frames();
    step('Cmd-K Theme: System goes back to following the page', st().theme === 'system' && kept() === 'system'
      && st().themeShown === (darkPage ? 'Neutral' : 'Paper'), `${st().theme} ${kept()}`);
    step('the theme steps leave the file as it was', same(bytes(), original));

    // Materials: Cmd-K "Edit material", the type buttons and sliders, the render restarts,
    // the download carries MATL chunks, and undo gives back the file.
    const mat = (slot) => Array.from(window.vxr.material(slot));
    await key('k', cmd);
    for (const ch of 'edit material') await key(ch);
    await key('Enter');
    step('Cmd-K "Edit material" opens the Material tab', st().colorEdit && !!hit('mt1'), JSON.stringify(st()));
    const slot = st().slot;
    const rs0 = st().render.restarts;
    await click(...hit('mt1'));
    await frames(2);
    step('Metal makes the slot metal and restarts the render', mat(slot)[0] === 1 && st().render.restarts > rs0, `${mat(slot)} ${st().render.restarts}`);
    const ro = hit('mat-rough');
    await drag(ro[0], ro[1], ro[0] - 150, ro[1]);
    step('the roughness slider sets 0', mat(slot)[1] === 0, `${mat(slot)}`);
    await key('z', cmd);
    step('one undo returns the roughness', mat(slot)[0] === 1 && Math.abs(mat(slot)[1] - 0.1) < 1e-6, `${mat(slot)}`);
    await click(...hit('mt3'));
    const em = hit('mat-flux');
    await drag(em[0], em[1], em[0] + 150, em[1]);
    step('Emit and its power slider', mat(slot)[0] === 3 && mat(slot)[6] === 4, `${mat(slot)}`);
    await click(...hit('mt4'));
    const sp = hit('mat-spec');
    await drag(sp[0], sp[1], sp[0] - 150, sp[1]);
    step('Plastic and its specular slider', mat(slot)[0] === 4 && mat(slot)[7] === 0, `${mat(slot)}`);
    await click(...hit('mt2'));
    const at = hit('mat-att');
    await drag(at[0], at[1], at[0] + 150, at[1]);
    step('Glass and its attenuation slider', mat(slot)[0] === 2 && mat(slot)[8] === 1, `${mat(slot)}`);
    const saved = bytes();
    let matl = 0;
    for (let i = 0; i + 4 <= saved.length; i++) if (saved[i] === 77 && saved[i + 1] === 65 && saved[i + 2] === 84 && saved[i + 3] === 76) matl++;
    step('the saved file has the material as a MATL chunk', matl >= 1, `${matl} MATL`);
    while (st().undo && mat(slot)[0] !== 0) await key('z', cmd);
    await key('Escape');
    step('undoing the material edits gives back the file', same(bytes(), original) && !st().colorEdit);
  }

  // The review step of an AI change, driven by a scripted request (window.vxr.stage): the
  // card and ghost, Before and After, a dropped step, other edits kept out, Escape discards,
  // Enter applies as one undo step named after the request, a change over 10,000 cells is
  // held until Allow, and the ask field reaches the assistant hook.
  {
    const base = bytes();
    const v0 = st().voxels;
    const script = JSON.stringify({ prompt: 'put a red block on top', calls: [
      { name: 'box', input: { from: [-2, 27, -2], to: [1, 29, 1], slot: 3 } },
      { name: 'palette_set', input: { slot: 3, hex: '#ff0000' } },
      { name: 'done', input: { summary: 'a red block' } },
    ] });
    const answers = JSON.parse(window.vxr.stage(script));
    await frames(4);
    let r = st().review;
    step('a scripted request opens the review card', !!r && answers[0].length === 3 && answers[0].every((a) => a.ok) && !!at('review-apply'), JSON.stringify(answers));
    {
      // The change under review opens the assistant, a full-height column with nothing of the
      // palette in it; the card sits in its thread, clear of the camera bar and the render corner.
      const rect = (n) => window.vxr.hit_rect(n);
      const clear = (a, b) => !b || !b.length || a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
      const [al, at2, ar, ab] = rect('assistant');
      const card = rect('review');
      const [cl, ct, cr] = card;
      step('the change under review opens the assistant, full height at the right edge', !!al && Math.abs(at2 - 60) < 1 && Math.abs(ar - (innerWidth - 12)) < 1 && ab <= innerHeight, JSON.stringify(rect('assistant')));
      step('the palette is not in the column', clear(rect('assistant'), rect('palette')), JSON.stringify([rect('palette'), rect('assistant')]));
      step('the card sits in the thread', cl >= al && cr <= ar && ct >= at2, JSON.stringify([card, rect('assistant')]));
      step('the camera bar and the render corner stay left of the column', ['nav', 'render'].every((n) => clear(rect('assistant'), rect(n))), JSON.stringify([rect('nav'), rect('render')]));
    }
    step('the card counts the box and lists slot 3',r && r.counts[0] + r.counts[2] === 48 && r.counts[0] > 0 && r.slots.join() === '3' && r.steps.length === 2 && r.summary === 'a red block', JSON.stringify(r));
    step('staged on the scene, no undo step yet', st().voxels === v0 + r.counts[0] && st().undoLabel === null, `${st().voxels}`);
    await key('z', cmd);
    await click(mx, my);
    step('Cmd-Z and a click wait while the change is under review', !!st().review && st().voxels === v0 + r.counts[0]);
    await clickAt('review-before');
    step('Before shows the scene as it was', st().review.before && st().voxels === v0 && same(bytes(), base));
    await clickAt('review-after');
    step('After shows the change again', !st().review.before && st().voxels === v0 + r.counts[0]);
    await clickAt('review-step-0');
    step('dropping the box step takes it out', st().review.steps[0].dropped && st().review.counts.join() === '0,0,0', JSON.stringify(st().review));
    await clickAt('review-step-0');
    await clickAt('review-ask');
    for (const ch of 'bigger') await key(ch);
    await key('Enter');
    step('ask for changes reaches the assistant hook', JSON.stringify(st().asks) === '["bigger"]' && !!st().review, JSON.stringify(st().asks));
    await key('Escape');
    step('Escape discards: the file as it was, no undo step', !st().review && same(bytes(), base) && st().undoLabel === null);
    // The change opened the panel; close it again for what follows.
    if (JSON.parse(window.vxr.ai()).open) await key('j', cmd);
    await frames(2);
    window.vxr.stage(script);
    await frames(3);
    await key('Enter');
    s = st();
    step('Enter applies as one undo step named after the request', !s.review && s.undoLabel === 'AI: put a red block on top' && s.voxels === v0 + r.counts[0], JSON.stringify(s.undoLabel));
    await key('z', cmd);
    step('undo puts the island back', same(bytes(), base));
    window.vxr.stage(JSON.stringify({ prompt: 'paint everything', calls: [
      { name: 'paint', input: { from: [-64, 0, -64], to: [63, 30, 63], slot: 5 } }] }));
    await frames(3);
    step('over 10,000 cells the card asks first', JSON.stringify(st().review.held) === '[10000,200000]' && !!at('review-allow'), JSON.stringify(st().review));
    await clickAt('review-allow');
    r = st().review;
    step('Allow stages it', r.held === null && r.counts[2] > 10000, JSON.stringify(r.counts));
    await clickAt('review-discard');
    step('Discard leaves the file as it was', !st().review && same(bytes(), base));
  }

  // The assistant from the page, through a stand-in Chat Completions server on this origin
  // (check-server.js): Cmd-J opens the panel on its key settings, the compatible endpoint takes
  // its URL and model, a key remembered in this browser is stored encrypted, a request from
  // the composer streams in and stages through the review card, the card's ask continues it,
  // Stop ends a slow answer, Cmd-K Tab opens the Ask AI bar, and the page's content security
  // policy keeps the page off a host it does not list.
  {
    const base = bytes();
    const ai = () => JSON.parse(window.vxr.ai());
    const seen = async () => (await fetch('/__fake/seen')).json();
    const until = async (f, n = 900) => { for (let i = 0; i < n && !f(); i++) await frames(1); return f(); };
    // Cmd-V in a field leaves the keydown to the browser, whose paste event then carries the
    // text (a prevented keydown fires none, so pasting did nothing).
    let clipKeys = true;
    const clipEvent = (type, text = '') => {
      const data = new DataTransfer();
      data.setData('text/plain', text);
      document.activeElement.dispatchEvent(new ClipboardEvent(type, { clipboardData: data, bubbles: true, cancelable: true }));
      return data.getData('text/plain');
    };
    const ime = document.getElementById('ime');
    const selects = async (k) => !(await key(k, cmd)) && ime.selectionStart < ime.selectionEnd && document.activeElement === ime;
    const clip = async (type, k, text = '') => {
      clipKeys &&= type === 'paste' ? !(await key(k, cmd)) : await selects(k);
      const out = clipEvent(type, text);
      clipKeys &&= ime.value === '';
      await frames();
      return out;
    };
    const paste = async (name, text) => {
      await clickAt(name);
      await key('a', cmd);
      await clip('paste', 'v', text);
    };
    // The card's ask above opened the panel on its key settings (there was no key yet).
    if (!ai().open) await key('j', cmd);
    step('the panel opens on its key settings while there is no key', ai().open && !!at('ai-key') && !!at('ai-pick-3'), JSON.stringify(ai()));
    await clickAt('ai-pick-3');
    step('picking the compatible endpoint keeps its settings open', ai().setup && !!at('ai-base') && !!at('ai-key'), JSON.stringify(ai()));
    await paste('ai-base', 'http://192.168.1.20:11434/v1');
    step('a host the browser cannot reach says so under the URL', !!at('ai-base-limit'));
    await paste('ai-base', 'http://example.com/v1');
    step('plain http to a host on the internet says the key would go in clear text', !!at('ai-base-clear-text') && !at('ai-base-limit'));
    await paste('ai-base', 'http://localhost:8080/v1');
    step('a local server on any port needs no line', !at('ai-base-limit'));
    await paste('ai-base', `${location.origin}/__fake/v1`);
    await key('Enter');
    await paste('ai-model', 'stand-in');
    await key('Enter');
    await clickAt('ai-model');
    await key('a', cmd);
    clipKeys &&= await selects('c');
    const copied = clipEvent('copy');
    clipKeys &&= ime.value === '';
    const cut = await clip('cut', 'x');
    await key('ArrowRight');
    await key('2');
    await key('Enter');
    step('Cmd-C copies and Cmd-X cuts a field\'s text onto the clipboard', copied === 'stand-in' && cut === 'stand-in' && ai().model === '2', JSON.stringify([copied, cut, ai()]));
    await paste('ai-model', 'stand-in');
    await key('Enter');
    step('Cmd-V, Cmd-X and Cmd-C in a field leave the browser\'s clipboard events, Cmd-C and Cmd-X with a selection to act on', clipKeys);
    let a = ai();
    step('the compatible endpoint takes its URL and model', a.kind === 'compatible' && a.base === `${location.origin}/__fake/v1` && a.model === 'stand-in', JSON.stringify(a));
    // On a short window the assistant's column is short: scroll its settings to the row.
    for (let i = 0; i < 20 && window.vxr.hit_rect('ai-remember')[3] > window.vxr.hit_rect('assistant')[3] - 8; i++) {
      const [al, , ar, ab] = window.vxr.hit_rect('assistant');
      ptr('pointermove', (al + ar) / 2, ab - 40);
      c.dispatchEvent(new WheelEvent('wheel', { clientX: (al + ar) / 2, clientY: ab - 40, deltaY: 120, bubbles: true, cancelable: true }));
      await frames(2);
    }
    await clickAt('ai-remember');
    step('remember in this browser shows its warning', true);
    // A right click on the focused field lands on the page's hidden field, whose browser menu
    // has Paste; a right click elsewhere opens no menu.
    const rightClick = (x, y) => {
      ptr('pointerdown', x, y, 2);
      const target = document.elementFromPoint(x, y);
      const menu = target.dispatchEvent(new MouseEvent('contextmenu', { clientX: x, clientY: y, button: 2, bubbles: true, cancelable: true }));
      return [target, menu];
    };
    await clickAt('ai-key');
    const [away, awayMenu] = rightClick(5, 5);
    ptr('pointerup', 5, 5, 2);
    await frames();
    await clickAt('ai-key');
    await key('a', cmd);
    const [kx, ky] = at('ai-key');
    const [onField, menu] = rightClick(kx, ky);
    const focused = document.activeElement === ime;
    clipEvent('paste', 'sk-test-not-a-real-key');
    ptr('pointerup', kx, ky, 2);
    await frames();
    step('a right click on a focused field opens the browser\'s menu, whose Paste reaches the field', away === c && !awayMenu && onField === ime && focused && menu && !ime.getAttribute('style'),
      JSON.stringify([away?.id, awayMenu, onField?.id, focused, menu, ime.getAttribute('style')]));
    await key('Enter');
    await frames(10);
    a = ai();
    const stored = await new Promise((resolve) => {
      const r = indexedDB.open('vxr-keys', 1);
      r.onsuccess = () => {
        const g = r.result.transaction('k').objectStore('k').get('key:compatible');
        g.onsuccess = () => { r.result.close(); resolve(g.result); };
      };
    });
    const plain = stored && new TextDecoder().decode(new Uint8Array(stored.ct)).includes('sk-test');
    const back = await window.vxrKeys.load();
    step('a remembered key is kept with the origin it was typed for, stored wrapped and reads back', a.hasKey[2] && a.remembered[2] && !!stored && !plain && back.length === 1 && back[0][0] === 'compatible' && back[0][1] === location.origin + '\nsk-test-not-a-real-key', JSON.stringify([a.hasKey, a.remembered, !!stored, plain]));
    if (ai().setup) await clickAt('ai-done');
    step('the panel turns to the conversation', !ai().setup && !!at('ai-draft'), JSON.stringify(ai()));
    // A request: streamed from the stand-in, its box staged under the card, its answer sent back.
    await paste('ai-draft', 'add a block');
    await key('Enter');
    step('Enter sends the request', ai().running, JSON.stringify(ai()));
    await until(() => !ai().running);
    a = ai();
    let r = st().review;
    let sv = await seen();
    step('the answer streams in and its calls stage through the card', a.answers.length === 1 && a.answers[0].progress === 'done' && a.answers[0].calls.join() === 'box,done' && r && r.counts[0] === 27 && r.summary === 'A stand-in block', JSON.stringify([a.answers, r]));
    step('the key went in the header, never in the body', sv.requests === 2 && sv.auth === 2 && sv.keyInBody === 0, JSON.stringify(sv));
    step('the stand-in reported its cost', Math.abs(a.answers[0].cost - 0.0084) < 1e-9 && Math.abs(a.spent - 0.0084) < 1e-9, JSON.stringify(a.answers[0]));
    await frames(30);
    // Ask for changes continues the same change and conversation.
    await paste('review-ask', 'another one');
    await key('Enter');
    await until(() => !ai().running);
    a = ai();
    sv = await seen();
    step('Ask for changes continues the conversation and the change', a.answers.length === 2 && a.answers[1].progress === 'done' && sv.requests === 4 && !!st().review, JSON.stringify([a.answers.length, sv]));
    await key('Enter');
    step('Enter applies it as one undo step', !st().review && st().undoLabel === 'AI: add a block', JSON.stringify(st().undoLabel));
    await key('z', cmd);
    step('undo puts the island back', same(bytes(), base));
    // Stop ends a slow answer; with nothing staged the card closes.
    await paste('ai-draft', 'a slow answer');
    await key('Enter');
    await until(() => (ai().answers.at(-1)?.text ?? '').includes('word3'));
    await clickAt('ai-stop');
    await frames(4);
    a = ai();
    step('Stop ends a slow answer and its empty change closes', !a.running && a.answers.at(-1).progress === 'stopped' && !st().review && !a.stopAsk, JSON.stringify([a.answers.at(-1), st().review]));
    // Cmd-K: Tab asks AI with what was typed, in the prompt bar, into the same conversation.
    await key('k', cmd);
    await clip('paste', 'v', 'one more block');
    await frames();
    await key('Tab');
    a = ai();
    step('Tab in Cmd-K opens the Ask AI bar with the query', !st().cmdk && a.askBar && a.askBar.text === 'one more block' && !a.askBar.sent, JSON.stringify(a.askBar));
    await key('Enter');
    await until(() => !ai().running);
    await frames(3);
    a = ai();
    step('its change lands in the card and the bar closes', a.answers.length === 4 && a.askBar === null && st().review && st().review.counts[0] === 27, JSON.stringify([a.answers.length, a.askBar, st().review]));
    await clickAt('review-discard');
    step('Discard leaves the island as it was', !st().review && same(bytes(), base));
    // The content security policy: the page reaches only the hosts it lists.
    const blocked = [];
    const onv = (e) => blocked.push(e.blockedURI);
    document.addEventListener('securitypolicyviolation', onv);
    let refused = false;
    try { await fetch('https://example.com/'); } catch { refused = true; }
    await frames(2);
    document.removeEventListener('securitypolicyviolation', onv);
    step('the content security policy refuses a host it does not list', refused && blocked.some((u) => u.startsWith('https://example.com')), JSON.stringify(blocked));
    await key('j', cmd);
    step('Cmd-J closes the panel', !ai().open);
  }

  // Save (download) and Open (file input).
  const input = document.getElementById('file');
  let picked = 0;
  const realClick = input.click;
  input.click = () => { picked++; };
  let blob = null;
  const realUrl = URL.createObjectURL;
  URL.createObjectURL = (b) => { blob = b; return realUrl.call(URL, b); };
  let downloaded = null;
  const realA = HTMLAnchorElement.prototype.click;
  HTMLAnchorElement.prototype.click = function () { downloaded = this.download; };
  try {
    await click(mx, my);
    step('Cmd-S is kept from the browser', await key('s', cmd));
    await frames();
    const saved = blob && new Uint8Array(await blob.arrayBuffer());
    const magic = saved && String.fromCharCode(...saved.slice(0, 4));
    step('Cmd-S downloads the scene as island.vox', magic === 'VOX ' && downloaded === 'island.vox', `${magic} ${downloaded}`);
    const kept = others(file);
    step('the saved edit keeps every other chunk of the file', saved && kept.length > 0 && kept.join('|') === others(saved).join('|'), `${kept.length} chunks`);
    blob = null;
    await clickAt('scene-select'); await frames(14); await clickAt('file-save');
    step('Save in the file menu downloads too', !!blob);
    await key('z', cmd);
    step('Cmd-O opens the file picker', (await key('o', cmd)) && picked === 1, `${picked}`);
    await clickAt('scene-select'); await frames(14); await clickAt('file-open');
    step('Open from disk in the file menu opens the file picker', picked === 2, `${picked}`);
    const dt = new DataTransfer();
    dt.items.add(new File([saved], 'saved.vox'));
    input.files = dt.files;
    input.dispatchEvent(new Event('change'));
    for (let i = 0; i < 60 && st().name !== 'saved.vox'; i++) await frames(1);
    s = st();
    step('opening the saved file restores the edit', s.name === 'saved.vox' && s.voxels === s0.voxels + 1, JSON.stringify(s));
    const bad = new DataTransfer();
    bad.items.add(new File([new Uint8Array([1, 2, 3])], 'bad.vox'));
    input.files = bad.files;
    input.dispatchEvent(new Event('change'));
    await frames(10);
    s = st();
    step('a broken file keeps the scene', s.name === 'saved.vox' && s.voxels === s0.voxels + 1);

    // World mode on the generated 22-world file (several objects, groups, linked copies):
    // pick, drag, undo, nudge, duplicate, linked copy, delete, Escape, Cmd-K, and a save
    // that keeps every other chunk, then undo back to the file's bytes.
    const worldFile = new Uint8Array(await (await fetch('__fixtures/22-world.vox')).arrayBuffer());
    const wdt = new DataTransfer();
    wdt.items.add(new File([worldFile], '22-world.vox'));
    input.files = wdt.files;
    input.dispatchEvent(new Event('change'));
    for (let i = 0; i < 60 && st().name !== '22-world.vox'; i++) await frames(1);
    await frames(6);
    const w0 = st();
    step('a file of several objects opens in world mode', w0.mode === 'world' && w0.objects === 6 && same(bytes(), worldFile), JSON.stringify(w0));
    // In world mode the OBJ export holds every shown object (the hidden ones are left out).
    blob = null; downloaded = null;
    await key('k', cmd);
    for (const ch of 'export obj') await key(ch);
    await key('Enter');
    await frames();
    {
      const files = blob ? unzip(new Uint8Array(await blob.arrayBuffer())) : {};
      const obj = files['22-world.obj'] ? new TextDecoder().decode(files['22-world.obj']) : '';
      const header = obj.match(/^# vxr OBJ export: (\d+) voxels/);
      step('in world mode Export OBJ downloads 22-world-obj.zip with every shown object', downloaded === '22-world-obj.zip' && header && +header[1] === w0.voxels, `${downloaded} ${header && header[0]} ${w0.voxels}`);
    }
    blob = null; downloaded = null;
    await key('k', cmd);
    for (const ch of 'export png slices') await key(ch);
    await key('Enter');
    await frames();
    {
      const sl = blob ? await slicePixels(blob) : null;
      step('in world mode Export PNG slices downloads 22-world-slices.png with every shown voxel', downloaded === '22-world-slices.png' && sl && sl.filled === w0.voxels, `${downloaded} ${sl && sl.filled} ${w0.voxels}`);
    }
    // A point on an object near the middle: a click there picks it and edits nothing.
    let at = null;
    for (const [dx, dy] of [[0, 0], [0, 30], [-40, 20], [40, 20], [0, 60], [-80, 40], [80, 40]]) {
      await click(640 + dx, 400 + dy);
      if (st().picked) { at = [640 + dx, 400 + dy]; break; }
    }
    s = st();
    step('a click in world mode picks an object and edits nothing', !!at && s.selected > 0 && s.voxels === w0.voxels && !s.undo, JSON.stringify(s));
    if (at) {
      const name = st().picked;
      await drag(at[0], at[1], at[0] + 90, at[1] + 10);
      s = st();
      step('a drag moves the picked object', s.picked === name && s.undo && !same(bytes(), worldFile), JSON.stringify(s));
      const moved = bytes();
      await key('z', cmd);
      step('one undo puts it back', same(bytes(), worldFile) && st().picked === name);
      await key('z', { metaKey: true, shiftKey: true });
      step('redo moves it again', same(bytes(), moved));
      await key('ArrowRight');
      step('an arrow nudges the picked object', !same(bytes(), moved) && st().voxels === w0.voxels);
      // Rotate from Cmd-K turns the picked object in place; four quarter turns are the same file.
      const nudged = bytes();
      const turn = async () => {
        await key('k', cmd);
        for (const ch of 'rotate y') await key(ch);
        await key('Enter');
      };
      await turn();
      s = st();
      step("Cmd-K 'Rotate Y' turns the picked object and says so", !same(bytes(), nudged) && s.objects === 6 && s.models === w0.models && s.picked === name && s.toast === `Rotated ${name} about Y`, JSON.stringify([s.picked, s.toast, s.objects]));
      for (let i = 0; i < 3; i++) await turn();
      step('four quarter turns give back the same file', same(bytes(), nudged) && st().picked === name);
      await key('d', cmd);
      s = st();
      step('Cmd-D duplicates it with its own model and picks the copy', s.objects === 7 && s.models === w0.models + 1 && !!s.picked, JSON.stringify(s));
      await key('d', { metaKey: true, shiftKey: true });
      s = st();
      step('Cmd-Shift-D makes a linked copy sharing the model', s.objects === 8 && s.models === w0.models + 1, JSON.stringify(s));
      await key('Backspace');
      s = st();
      step('Backspace deletes the picked object', s.objects === 7 && s.picked === null && s.selected === 0, JSON.stringify(s));
      await click(...at);
      const had = st().picked;
      await key('Escape');
      step('Escape picks nothing', !!had && st().picked === null);
      await click(...at);
      await key('k', cmd);
      for (const ch of 'duplicate object') await key(ch);
      await key('Enter');
      step("Cmd-K 'Duplicate object'", st().objects === 8, JSON.stringify(st()));
      const edited = bytes();
      step('the edited world keeps every other chunk of the file', others(edited).join('|') === others(worldFile).join('|'));
      for (let i = 0; i < 20 && st().undo; i++) await key('z', cmd);
      step('every world edit undone gives back the file', same(bytes(), worldFile) && st().objects === 6, JSON.stringify(st()));
    }

    // The scene tree: rows, a row click picks, the eye and H hide, a double-click renames
    // (Escape cancels), and in model mode a row click edits that object.
    const rows = st().tree;
    const node = (name) => (st().tree.find((r) => r.name === name) || {}).node;
    const treeC = rows.find((r) => r.name === 'tree c');
    step('the scene tree shows every object and group', rows.length === 8 && !!treeC && treeC.depth === 2 && treeC.linked === 3 && rows.some((r) => r.name === 'lost gem' && r.hidden), JSON.stringify(rows));
    {
      const box = (n) => window.vxr.hit_rect(n);
      const apart = (a, b) => a.length === 4 && b.length === 4 && (a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1]);
      await clickAt('rail-color');
      await clickAt('edit-color');
      const [pal, ed] = [box('palette'), box('color-edit')];
      const clearTree = rows.every((r) => apart(ed, box(`tree-${r.node}`)) && apart(pal, box(`tree-${r.node}`)));
      step('with the scene tree the colour editor opens right of the palette, clear of the rail and tree', st().colorEdit && Math.abs(ed[0] - pal[2] - 8) < 1 && ed[0] > box('rail-color')[2] && clearTree, JSON.stringify([pal, ed]));
      await key('Escape');
      await key('Escape');
      step('Escape closes the editor and the palette on the world', !st().colorEdit && !st().paletteOpen, JSON.stringify(st().paletteOpen));
    }
    const slab = node('slab');
    await chip(`tree-${slab}`);
    step('a tree row click picks its object', st().picked === 'slab' && st().treeOn === slab, JSON.stringify(st()));
    const t0 = st().voxels;
    await chip(`tree-eye-${slab}`);
    s = st();
    step('the row eye hides the object as one undo step', s.voxels === t0 - 64 && s.undo, JSON.stringify(s));
    await key('z', cmd);
    step('undo shows it again', st().voxels === t0 && same(bytes(), worldFile));
    await key('h');
    const hHid = st().voxels === t0 - 64;
    await key('h');
    step('H hides and shows the picked object', hHid && st().voxels === t0);
    const pause = () => new Promise((r) => setTimeout(r, 400));
    // Two presses one frame apart, so they stay inside egui's 0.3 s double-click window even
    // when headless Chrome draws slowly (two whole clicks are nine frames apart).
    const dbl = async (name) => {
      await pause();
      const h = window.vxr.hit(name);
      if (!h.length) return;
      ptr('pointermove', h[0], h[1]); await frames();
      for (const type of ['pointerdown', 'pointerup', 'pointerdown', 'pointerup']) { ptr(type, h[0], h[1]); await frames(1); }
      await frames();
    };
    await dbl(`tree-${slab}`);
    const field = window.vxr.hit('tree-rename').length > 0;
    await key('a', cmd);
    for (const ch of 'floor') await key(ch);
    await key('Enter');
    step('a double-click on a row renames it', field && node('floor') === slab, JSON.stringify(st().tree));
    await key('z', cmd);
    step('the rename is one undo step', node('slab') === slab && same(bytes(), worldFile));
    await dbl(`tree-${slab}`);
    await key('x');
    await key('Escape');
    step('Escape cancels a rename', node('slab') === slab && st().picked === 'slab' && window.vxr.hit('tree-rename').length === 0);

    // Groups: a group row picks the group, a drag on one of its objects and the arrows move
    // it whole, Cmd-D copies it, Cmd-Shift-G ungroups, Cmd-G and Cmd-K 'Ungroup' wrap an
    // object and take it out again, Tab edits the group's first object.
    const trees = node('trees');
    await pause();
    await chip(`tree-${trees}`);
    s = st();
    step('a group row picks the group and selects its objects', s.picked === 'trees' && s.treeOn === trees && s.selected > 0, JSON.stringify(s));
    let groupDrag = false;
    for (const [dx, dy] of [[0, 0], [0, 30], [-40, 20], [40, 20], [0, 60], [-80, 40], [80, 40], [-40, -20], [40, -20]]) {
      await pause();
      await chip(`tree-${trees}`);
      await drag(640 + dx, 400 + dy, 640 + dx + 90, 400 + dy + 10);
      if (st().picked === 'trees' && !same(bytes(), worldFile)) { groupDrag = true; break; }
      if (st().undo) await key('z', cmd);
    }
    step('a drag on an object of the picked group moves the group', groupDrag, JSON.stringify(st()));
    await key('z', cmd);
    step('the group drag is one undo step', same(bytes(), worldFile) && st().picked === 'trees');
    await key('ArrowRight');
    step('an arrow nudges the picked group', !same(bytes(), worldFile) && st().picked === 'trees');
    await key('z', cmd);
    await key('d', cmd);
    s = st();
    step('Cmd-D copies the group and its objects', s.objects === 9 && s.tree.length === 13, JSON.stringify(s));
    await key('z', cmd);
    await pause();
    await chip(`tree-${trees}`);
    await key('g', { metaKey: true, shiftKey: true });
    s = st();
    step('Cmd-Shift-G ungroups the picked group', s.tree.length === 7 && s.picked === 'tree a' && node('trees') === undefined, JSON.stringify(s));
    await key('z', cmd);
    step('ungrouping is one undo step', st().tree.length === 8 && same(bytes(), worldFile));
    await pause();
    await chip(`tree-${slab}`);
    await key('g', cmd);
    s = st();
    const wrapped = s.tree.find((r) => r.node === slab);
    step('Cmd-G puts the picked object into a new group', s.tree.length === 9 && s.picked === 'group 1' && wrapped && wrapped.depth === 1, JSON.stringify(s));
    await key('k', cmd);
    for (const ch of 'ungroup') await key(ch);
    await key('Enter');
    step("Cmd-K 'Ungroup' takes it out again", st().tree.length === 8 && st().picked === 'slab', JSON.stringify(st()));
    for (let i = 0; i < 2; i++) await key('z', cmd);
    // Cmd-click on a second row picks both; Cmd-G groups them as one undo step, and
    // Backspace deletes them both as one undo step.
    await pause();
    await chip(`tree-${slab}`);
    const treesRow = window.vxr.hit(`tree-${trees}`);
    await click(treesRow[0], treesRow[1], cmd);
    s = st();
    const pickedSelected = s.selected;
    step('Cmd-click on a second tree row picks both', JSON.stringify(s.picks) === JSON.stringify([slab, trees]) && s.treeOn === trees && s.selected > 0, JSON.stringify(s.picks));
    await key('g', cmd);
    s = st();
    const pairRow = s.tree.find((r) => r.name === 'group 1');
    step('Cmd-G groups both picked rows in one new group', s.tree.length === 9 && s.picked === 'group 1' && pairRow && pairRow.depth === 0 && s.tree.filter((r) => r.depth === 1 && (r.node === slab || r.node === trees)).length === 2 && s.selected === pickedSelected, JSON.stringify(s.tree));
    await key('z', cmd);
    step('grouping both picked rows is one undo step', st().tree.length === 8 && same(bytes(), worldFile));
    await pause();
    await chip(`tree-${slab}`);
    await click(treesRow[0], treesRow[1], cmd);
    await key('Backspace');
    s = st();
    step('Backspace deletes both picked rows', s.tree.length === 2 && s.picks.length === 0, JSON.stringify(s.tree));
    await key('z', cmd);
    step('deleting both picked rows is one undo step', st().tree.length === 8 && same(bytes(), worldFile));
    await key('Escape');
    // A drag of a tree row moves it in the tree (onto a group row: into the group), and
    // Cmd-K steps the picked row down among its group, one undo step each.
    const treeOrder = () => st().tree.map((r) => `${r.name}:${r.depth}`).join(',');
    const treeOrder0 = treeOrder();
    await pause();
    const rowFrom = window.vxr.hit(`tree-${slab}`);
    const rowTo = window.vxr.hit(`tree-${trees}`);
    await drag(rowFrom[0], rowFrom[1], rowTo[0], rowTo[1]);
    s = st();
    step('a tree row dragged onto a group row goes into the group, in place', treeOrder() === 'trees:0,tree a:1,tree b:1,grove:1,tree c:2,slab:1,gem:0,lost gem:0' && s.picked === 'slab' && s.objects === 6 && !same(bytes(), worldFile) && window.vxr.hit('tree-drop').length === 0, treeOrder());
    await key('z', cmd);
    step('the row drag is one undo step', treeOrder() === treeOrder0 && same(bytes(), worldFile), treeOrder());
    await pause();
    await chip(`tree-${slab}`);
    await key('k', cmd);
    for (const ch of 'move down in scene') await key(ch);
    await key('Enter');
    step("Cmd-K 'Move down in scene tree' steps the picked row", treeOrder() === 'trees:0,tree a:1,tree b:1,grove:1,tree c:2,slab:0,gem:0,lost gem:0' && st().picked === 'slab', treeOrder());
    await key('z', cmd);
    step('every group edit undone gives back the file', same(bytes(), worldFile), JSON.stringify(st()));

    // Layers: the LAYERS list, a layer's eye, a layer row click moving the picked object onto
    // it, a double-click rename, + and Cmd-K 'New layer', one undo step each.
    const layers = () => st().layers.map((l) => [l.id, l.name, l.objects, l.hidden].join(':')).join(',');
    step('the LAYERS list shows the file layers', layers() === '0:ground:2:false,1:trees:3:false,2:secret:1:true' && window.vxr.hit('layer-add').length > 0, layers());
    const l0 = st().voxels;
    await chip('layer-eye-2');
    step("a layer's eye shows the secret layer's gem", st().voxels === l0 + 1 && !st().layers[2].hidden, layers());
    await key('z', cmd);
    step('showing a layer is one undo step', st().voxels === l0 && same(bytes(), worldFile));
    await pause();
    await chip(`tree-${slab}`);
    const onGround = st().layerOn === 0;
    await chip('layer-1');
    s = st();
    step('a layer row click puts the picked object on that layer', onGround && s.layerOn === 1 && s.tree.find((r) => r.node === slab).layer === 1 && s.layers[1].objects === 4, layers());
    await chip('layer-eye-1');
    step('hiding that layer hides the object', st().voxels < l0 - 64, `${st().voxels}`);
    await key('z', cmd);
    await key('z', cmd);
    step('moving to a layer and hiding it undo one step each', same(bytes(), worldFile) && st().layerOn === 0);
    await dbl('layer-0');
    const layerField = window.vxr.hit('tree-rename').length > 0;
    await key('a', cmd);
    for (const ch of 'floor') await key(ch);
    await key('Enter');
    step('a double-click renames a layer', layerField && st().layers[0].name === 'floor', layers());
    await key('z', cmd);
    await chip('layer-add');
    const plus = st().layers.length === 4 && st().layers[3].name === 'layer 3';
    await key('k', cmd);
    for (const ch of 'new layer') await key(ch);
    await key('Enter');
    step("+ and Cmd-K 'New layer' add layers", plus && st().layers.length === 5, layers());
    for (let i = 0; i < 2; i++) await key('z', cmd);
    step('every layer edit undone gives back the file', same(bytes(), worldFile) && st().layers.length === 3, layers());
    await pause();
    await chip(`tree-${trees}`);
    await key('Tab');
    step('Tab with a group picked edits its first object', st().mode === 'object' && st().treeOn === node('tree a'), JSON.stringify(st()));
    await key('Tab');
    await pause();
    await chip(`tree-${slab}`);
    await key('Tab');
    const treeA = node('tree a');
    await chip(`tree-${treeA}`);
    s = st();
    step('in model mode a tree row click edits that object', s.mode === 'object' && s.treeOn === treeA, JSON.stringify(s));
    await key('Tab');
    step('the tree leaves the file as it was', same(bytes(), worldFile) && st().mode === 'world');

    // Selection to new object on the generated 23-desk, one model: the cup selected by colour
    // becomes an object of its own through the flyout's button (its row on, its rename field
    // open, a typed name kept) and Cmd-K (Escape keeps the default name), Tab goes to the
    // world and back, and undo and redo give the file's and the split's bytes.
    const deskFile = new Uint8Array(await (await fetch('__fixtures/23-desk.vox')).arrayBuffer());
    const ddt = new DataTransfer();
    ddt.items.add(new File([deskFile], '23-desk.vox'));
    input.files = ddt.files;
    input.dispatchEvent(new Event('change'));
    for (let i = 0; i < 60 && st().name !== '23-desk.vox'; i++) await frames(1);
    await frames(6);
    const d0 = st();
    step('23-desk opens as one model, without a scene tree', d0.mode === 'object' && d0.objects === 1 && d0.voxels === 296 && d0.tree.length === 0, JSON.stringify(d0));
    await chip('sw1');
    await key('k', cmd);
    for (const ch of 'select color') await key(ch);
    await key('Enter');
    s = st();
    step('Cmd-K Select color selects the white cup', s.selected === 52 && s.tool === 'Select' && window.vxr.hit('to-object').length === 2, JSON.stringify(s));
    await chip('to-object');
    s = st();
    const cupNode = s.treeOn;
    step('the flyout\'s To new object makes the cup an object, picked in the tree with its rename field open', s.mode === 'object' && s.objects === 2 && s.voxels === 52 && s.selected === 52 && s.tree.length === 2 && s.renaming === cupNode && s.tree[1].node === cupNode && s.tree[1].name === 'object 2' && window.vxr.hit('tree-rename').length === 2, JSON.stringify(s));
    await key('a', cmd);
    for (const ch of 'mug') await key(ch);
    await key('Enter');
    s = st();
    step('a typed name and Enter rename it', s.tree[1].name === 'mug' && s.renaming === null && s.undoLabel === null && s.undo, JSON.stringify(s));
    await key('z', cmd);
    await key('z', cmd);
    s = st();
    step('undo takes the name, then the object, back to the file', same(bytes(), deskFile) && s.objects === 1 && s.voxels === 296 && s.selected === 52, JSON.stringify(s));
    await key('k', cmd);
    for (const ch of 'selection to new object') await key(ch);
    await key('Enter');
    const viaCmdK = st().objects === 2 && st().renaming === cupNode;
    await key('Escape');
    s = st();
    step("Cmd-K 'Selection to new object' does it too, and Escape keeps the default name", viaCmdK && s.renaming === null && s.tree[1].name === 'object 2' && s.selected === 52, JSON.stringify(s));
    const deskSplit = bytes();
    await key('Tab');
    const inWorld = st().mode === 'world' && st().picked === 'object 2' && st().voxels === 296;
    await key('Tab');
    step('Tab goes to the world, the new object picked, and back into it', inWorld && st().mode === 'object' && st().treeOn === cupNode && st().voxels === 52, JSON.stringify(st()));
    await key('a', cmd);
    await chip('to-object');
    step('with the whole model selected To new object does nothing', st().objects === 2 && same(bytes(), deskSplit), JSON.stringify(st()));
    await key('z', cmd);
    const deskUndone = same(bytes(), deskFile);
    await key('z', { metaKey: true, shiftKey: true });
    step('undo and redo give the file and the split back', deskUndone && same(bytes(), deskSplit) && st().objects === 2, JSON.stringify(st()));
    // Organize into objects (AI): Cmd-K sends the canned request to the stand-in provider
    // (check-server.js), whose make_object and rename calls show on the review card as new
    // objects and a name, the voxels still in the model; Enter makes them in the world as one
    // undo step.
    await key('z', cmd);
    await key('k', cmd);
    for (const ch of 'organize into objects') await key(ch);
    await key('Enter');
    const lines = () => (st().review?.world || []).map((l) => `${l.label} ${l.text} ${l.detail}`.trim()).join('|');
    for (let i = 0; i < 900 && !(lines().includes('OBJECT 1') && st().review.summary); i++) await frames(1);
    s = st();
    step("Cmd-K 'Organize into objects (AI)' sends the canned request", s.review?.prompt.startsWith('Split this scene into one object per real-world thing') && s.review.summary === 'A stand-in block', JSON.stringify(s.review));
    step('the review card lists the new objects and the name, no voxel changes', s.review && s.review.counts.join() === '0,0,0' && s.review.objects === 3 && lines() === 'NEW 2 "mug" 60 voxels|NEW 3 "book" 60 voxels|OBJECT 1 named "desk"' && window.vxr.hit('review-object-2').length === 2, JSON.stringify(s.review));
    step('staged: the voxels stay in the model, the world as it was', s.voxels === 296 && s.objects === 1 && same(bytes(), deskFile), JSON.stringify(s));
    await key('Enter');
    await frames(2);
    s = st();
    step('Enter makes them in the world as one undo step', s.review === null && s.objects === 3 && s.voxels === 176 && s.tree.map((r) => r.name).join() === 'desk,mug,book' && s.undoLabel?.startsWith('AI: Split this scene'), JSON.stringify(s));
    await key('Tab');
    step('the world shows every voxel, each in one object', st().mode === 'world' && st().voxels === 296, JSON.stringify(st()));
    await key('Tab');
    await key('z', cmd);
    step('undo gives the file back', same(bytes(), deskFile) && st().objects === 1, JSON.stringify(st()));
    await key('Escape');
    await key('a');
  } finally {
    input.click = realClick;
    URL.createObjectURL = realUrl;
    HTMLAnchorElement.prototype.click = realA;
  }

  // New scene: Cmd-N (a browser may keep it for itself, so Cmd-K and the top bar's New work
  // too). Nothing unsaved starts at once; an edit, or an undo past a save, asks first, in the
  // editor's own panel, which takes the keys and the pointer until it is answered.
  await click(mx, my);
  bytes();
  await key('n', cmd);
  step('New scene after an edit and a save starts at once', !st().confirmNew && st().name === 'Untitled' && st().voxels === 0, JSON.stringify(st()));
  await key('n', cmd);
  s = st();
  step('New scene with nothing to lose starts at once', s.name === 'Untitled' && !s.confirmNew && s.voxels === 0 && !s.undo && s.bounds.join() === '128,128,128', JSON.stringify(s));
  await click(mx, my);
  const newEdited = st().voxels;
  await key('n', cmd);
  step('New scene after an edit asks first and keeps the scene', newEdited > 0 && st().confirmNew && st().voxels === newEdited, `${newEdited}`);
  const fileInput = document.getElementById('file');
  let newPicked = 0;
  const inputClick = fileInput.click;
  fileInput.click = () => { newPicked++; };
  await clickAt('scene-select'); await frames(14); await clickAt('file-open');
  await click(mx + 240, my);
  await drag(mx + 240, my, mx + 300, my, 2);
  fileInput.click = inputClick;
  step('the confirm takes the pointer: the Open button, a click and an orbit in the view do nothing', st().confirmNew && newPicked === 0 && st().voxels === newEdited && !camMoved(st(), s), `${newPicked}`);
  await clickAt('new-cancel');
  step('Cancel keeps the scene', !st().confirmNew && st().voxels === newEdited);
  await key('n', cmd);
  await key('Escape');
  step('Escape keeps the scene', !st().confirmNew && st().voxels === newEdited);
  await clickAt('scene-select'); await frames(14); await clickAt('file-new');
  step("New scene in the file menu asks first", st().confirmNew && !!at('new-discard'));
  await clickAt('new-discard');
  s = st();
  step('Start new clears the scene, its history and its name', !s.confirmNew && s.voxels === 0 && !s.undo && s.name === 'Untitled' && s.bounds.join() === '128,128,128', JSON.stringify(s));
  await click(mx, my);
  await key('k', cmd);
  for (const ch of 'new scene') await key(ch);
  await key('Enter');
  step("Cmd-K 'New scene' asks first", st().confirmNew && !st().cmdk);
  await key('Enter');
  step('Enter starts the new scene', !st().confirmNew && st().voxels === 0);
  await click(mx, my);
  bytes();
  await key('z', cmd);
  await key('n', cmd);
  step('New scene after a save and an undo asks first', st().confirmNew && st().voxels === 0);
  await key('Enter');
  await click(mx, my);
  await key('n', cmd);
  window.vxr.open(bytes(), 'opened.vox');
  await frames(4);
  step('Open behind the confirm closes it', !st().confirmNew && st().name === 'opened.vox');
  await key('n', cmd);
  await click(mx, my);
  const afterNew = st().voxels;
  const newSaved = bytes();
  window.vxr.open(newSaved, 'after-new.vox');
  await frames(4);
  s = st();
  step('Save after New writes one model', afterNew > 0 && s.mode === 'object' && s.objects === 1 && s.voxels === afterNew, JSON.stringify([afterNew, s.mode, s.objects, s.voxels]));

  // Projects: about 2 s after the edits settle the scene's draft is kept in IndexedDB, the
  // scene still unsaved; the list under the scene name opens each project, a scene with a
  // newer draft asks Restore or Discard, Save deletes the draft, and with File System Access
  // Save and Open go through a handle to the file. The Storage line's Clear empties it.
  {
    const until = async (f, ms = 6000) => {
      const t = performance.now();
      while (!f() && performance.now() - t < ms) await frames(1);
      return f();
    };
    const here = () => { const s = st(); return s.current === null ? null : s.projects[s.current]; };
    let dl = null;
    const realA = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function () { dl = this.download; };
    const fromList = async (k) => {
      if (!st().projectsMenu) { await clickAt('library'); await frames(14); }
      const name = st().projects[k]?.name;
      await clickAt(`project-${k}`);
      await until(() => st().name === name && !st().projectsMenu);
      return name;
    };
    // A draft some earlier step left behind is not what these steps ask about.
    const dismiss = async () => { if (await until(() => st().restore, 300)) await clickAt('restore-discard'); };
    try {
      window.vxr.open(new Uint8Array(await (await fetch('scene.vox')).arrayBuffer()), 'island.vox');
      await frames(6);
      await dismiss();
      const file = st().name;
      const base = st().voxels;
      await click(mx, my);
      const edited = st().voxels;
      step('an edit is not kept as a draft at once', !here()?.draft && st().unsaved, JSON.stringify(here()));
      const t0 = performance.now();
      const drafted = await until(() => here()?.draft);
      const took = performance.now() - t0;
      const kept = drafted && await window.vxrProjects.get(`drafts/${here().id}.vox`);
      step('about 2 s after the edits settle the scene is kept as a draft in IndexedDB, still unsaved',
        drafted && took > 1500 && took < 4500 && kept instanceof Uint8Array && String.fromCharCode(...kept.slice(0, 4)) === 'VOX ' && st().unsaved && here().thumb > 0,
        JSON.stringify([took, here(), kept && kept.length]));
      await clickAt('library');
      await frames(14);
      s = st();
      step('the Library crumb opens the library, newest first, with the Storage line', s.projectsMenu && s.projects[0].name === file && !!at('project-0') && !!at('projects-clear') && s.storage[0] > 0 && s.storage[1] === 200 * 1024 * 1024, JSON.stringify([s.projectsMenu, s.projects.map((p) => p.name), s.storage]));
      // The check server has no /api, so /api/me answers 404: sign-in is off and the list has
      // no Library row.
      step('with no /api the account is off and the list has no Library row', s.account === 'off' && !at('projects-sign-in') && !at('projects-account'), JSON.stringify(s.account));
      await key('Escape');
      step('Escape closes the list', !st().projectsMenu);
      const other = await fromList(1);
      await dismiss();
      step('a row opens its project from the copy this browser keeps', st().name === other && !st().unsaved, JSON.stringify([other, st().name]));
      await fromList(1);
      s = st();
      step('opening a scene with a newer draft asks Restore or Discard', s.name === file && s.restore?.name === file && !s.restore.changed && s.voxels === base && !!at('restore-restore'), JSON.stringify(s.restore));
      await clickAt('restore-restore');
      await until(() => st().voxels === edited);
      s = st();
      step('Restore brings the draft back, still unsaved', !s.restore && s.voxels === edited && s.unsaved && here().draft, JSON.stringify([s.voxels, edited, s.unsaved]));
      await fromList(1);
      await dismiss();
      await fromList(1);
      await until(() => st().restore);
      await clickAt('restore-discard');
      s = st();
      step('Discard keeps the file as it was and deletes the draft', !s.restore && s.name === file && s.voxels === base && !s.unsaved && !here().draft, JSON.stringify([s.voxels, base, here()]));
      await click(mx, my);
      await until(() => here()?.draft);
      dl = null;
      await key('s', cmd);
      s = st();
      step('Save downloads the file and deletes its draft', dl === file && !s.unsaved && !here().draft && here().copy > 0 && !(await window.vxrProjects.get(`drafts/${here().id}.vox`)), JSON.stringify([dl, here()]));

      // File System Access: handles to files in the page's private storage stand in for the
      // ones the browser's pickers give.
      const dir = await navigator.storage.getDirectory();
      const fh = await dir.getFileHandle('handle.vox', { create: true });
      let asked = 0;
      window.showSaveFilePicker = async () => { asked++; return fh; };
      window.showOpenFilePicker = async () => { asked++; return [fh]; };
      dl = null;
      await key('s', cmd);
      await until(() => st().name === 'handle.vox');
      const onDisk = async () => new Uint8Array(await (await fh.getFile()).arrayBuffer());
      step('with File System Access Save asks where once and writes the file through its handle', st().name === 'handle.vox' && asked === 1 && !dl && here().handle && same(await onDisk(), bytes()), JSON.stringify([st().name, asked, dl, here()]));
      await click(mx, my);
      await until(() => here()?.draft);
      await key('s', cmd);
      await until(() => !st().unsaved);
      step('the next Save writes through the same handle without asking, and deletes the draft', asked === 1 && !st().unsaved && !here().draft && same(await onDisk(), bytes()), JSON.stringify([asked, here()]));
      const count = st().projects.length;
      await key('o', cmd);
      await until(() => asked === 2 && st().current === 0, 2000);
      await frames(4);
      step('opening the same file again through the picker finds its project', asked === 2 && st().name === 'handle.vox' && st().projects.length === count, JSON.stringify([asked, st().projects.length, count]));
      await fromList(1);
      await dismiss();
      await fromList(1);
      step('the list opens it again through its handle', st().name === 'handle.vox' && asked === 2 && same(bytes(), await onDisk()));

      // Save as… (Cmd-Shift-S) always asks where, and the scene is then the new file, a project
      // of its own; the old file keeps what it last saved.
      const typed = async (text) => { for (const ch of text) await key(ch); await key('Enter'); };
      const fileMenuRow = async (row) => { await clickAt('scene-select'); await frames(14); await clickAt(row); await frames(4); };
      const fhAs = await dir.getFileHandle('handle-as.vox', { create: true });
      let suggested = null;
      window.showSaveFilePicker = async (o) => { asked++; suggested = o?.suggestedName; return fhAs; };
      const [oldId, listed] = [here().id, st().projects.length];
      const oldBytes = await onDisk();
      await click(mx, my);
      step('Cmd-Shift-S is kept from the browser', await key('s', { metaKey: true, shiftKey: true }));
      await until(() => st().name === 'handle-as.vox');
      const onDiskAs = async () => new Uint8Array(await (await fhAs.getFile()).arrayBuffer());
      s = st();
      step('Save as… asks where, and the scene is the new file as a project of its own',
        s.name === 'handle-as.vox' && asked === 3 && suggested === 'handle.vox' && here().id !== oldId && here().handle
          && s.projects.length === listed + 1 && !s.unsaved && same(await onDiskAs(), bytes()) && same(await onDisk(), oldBytes),
        JSON.stringify([s.name, asked, suggested, here(), s.projects.length, listed]));

      // Rename… renames the file behind the handle in its folder (FileSystemHandle.move).
      await fileMenuRow('file-rename');
      const field = !!at('scene-rename');
      await typed('moved');
      await until(() => st().name === 'moved.vox');
      s = st();
      const names = [];
      for await (const n of dir.keys()) names.push(n);
      const movedBytes = new Uint8Array(await (await (await dir.getFileHandle('moved.vox')).getFile()).arrayBuffer());
      step('Rename… opens a field on the name and Enter renames the file through its handle',
        field && s.name === 'moved.vox' && here().name === 'moved.vox' && names.includes('moved.vox')
          && !names.includes('handle-as.vox') && same(movedBytes, bytes()) && s.toast === 'Renamed to moved.vox',
        JSON.stringify([field, s.name, here(), names, s.toast]));
      await fileMenuRow('file-rename');
      await key('x');
      await key('Escape');
      step('Escape cancels the rename', st().name === 'moved.vox' && !at('scene-rename'), st().name);
      await fileMenuRow('file-rename');
      await typed('a:b');
      step('an invalid name says why and renames nothing', st().name === 'moved.vox' && /^Could not rename: .*":"/.test(st().toast || ''), st().toast);

      // With no save picker (Safari, Firefox) Save as… asks for the name in the top bar, then
      // downloads the file under it and keeps its copy; Rename renames that project's record.
      window.showOpenFilePicker = window.showSaveFilePicker = undefined;
      dl = null;
      await key('s', { metaKey: true, shiftKey: true });
      await frames(4);
      const asksName = !!at('scene-rename');
      await typed('copy');
      await until(() => st().name === 'copy.vox');
      s = st();
      step('with no save picker Save as… asks the name, downloads it and keeps its copy',
        asksName && dl === 'copy.vox' && s.name === 'copy.vox' && !here().handle && here().copy > 0 && !s.unsaved,
        JSON.stringify([asksName, dl, s.name, here()]));
      dl = null;
      await fileMenuRow('file-rename');
      await typed('kept');
      await until(() => st().name === 'kept.vox');
      step('Rename… renames a kept copy in the list, with no download', st().name === 'kept.vox' && here().name === 'kept.vox' && dl === null && st().toast === 'Renamed to kept.vox', JSON.stringify([st().name, here(), dl, st().toast]));
      await fileMenuRow('file-rename');
      await typed('moved');
      step('a name another project has says so and renames nothing', st().name === 'kept.vox' && (st().toast || '').includes('another scene is named moved'), st().toast);
      await dir.removeEntry('handle.vox');
      await dir.removeEntry('moved.vox');

      await clickAt('library');
      await frames(14);
      await clickAt('projects-clear');
      s = st();
      step('Clear asks again before it clears', s.projectsMenu && s.projects.length > 1, `${s.projects.length}`);
      await clickAt('projects-clear');
      s = st();
      step('the second Clear forgets every other project with its draft, thumbnail and file', s.projects.length === 1 && s.projects[0].name === 'kept.vox' && s.projects[0].thumb > 0 && s.storage[0] === s.projects[0].thumb + s.projects[0].copy, JSON.stringify([s.projects, s.storage]));
      await key('Escape');

      // Two different files with one name are two projects; the same file again finds its own.
      const island = new Uint8Array(await (await fetch('scene.vox')).arrayBuffer());
      window.vxr.open(newSaved, 'same.vox');
      await frames(4);
      const sameA = here().id;
      window.vxr.open(island, 'same.vox');
      await frames(4);
      const sameB = here().id;
      window.vxr.open(newSaved, 'same.vox');
      await frames(4);
      s = st();
      step('two files with one name through the file input are two projects, and the first again is its own', sameA !== sameB && here().id === sameA && s.projects.length === 3 && s.voxels === afterNew, JSON.stringify([sameA, sameB, s.projects.map((p) => p.name)]));
      const held = await navigator.locks.query();
      step('the page holds its open project with a Web Lock', held.held.some((l) => l.name === `vxr-open-${sameA}`) && !held.held.some((l) => l.name === `vxr-open-${sameB}`), JSON.stringify(held.held.map((l) => l.name)));

      // Another tab of the page: what it writes to the list shows here, and the project it
      // has open is safe from this tab's Clear.
      const tab = new BroadcastChannel('vxr-projects');
      const record = { id: 'tab-b', name: 'other-tab.vox', handle: false, copy: 10, edited: 1, used: 1, thumb: 0 };
      tab.postMessage({ key: 'list/tab-b.json', bytes: new TextEncoder().encode(JSON.stringify(record)) });
      const named = (n) => st().projects.some((p) => p.name === n);
      step("another tab's new project shows in the list", await until(() => named('other-tab.vox'), 2000), JSON.stringify(st().projects.map((p) => p.name)));
      tab.postMessage({ key: 'list/tab-b.json', bytes: null });
      step("another tab's forgotten project leaves the list", await until(() => !named('other-tab.vox'), 2000));
      let letGo;
      const holding = new Promise((r) => { letGo = r; });
      await new Promise((locked) => navigator.locks.request(`vxr-open-${sameB}`, () => { locked(); return holding; }));
      tab.postMessage({ holds: true });
      await frames(6);
      await clickAt('library');
      await frames(14);
      await clickAt('projects-clear');
      await clickAt('projects-clear');
      s = st();
      step("Clear keeps the project another tab has open", s.projects.length === 2 && s.projects.some((p) => p.id === sameB) && here().id === sameA, JSON.stringify(s.projects.map((p) => p.name)));
      await key('Escape');
      letGo();
      tab.close();
    } finally {
      HTMLAnchorElement.prototype.click = realA;
      window.showOpenFilePicker = window.showSaveFilePicker = undefined;
    }
  }

  // Resize: the canvas follows its box at the device pixel ratio.
  c.style.width = '900px';
  c.style.height = '500px';
  await frames(6);
  s = st();
  step('resize follows the canvas', s.size[0] === Math.round(900 * devicePixelRatio) && s.size[1] === Math.round(500 * devicePixelRatio), `${s.size}`);
  c.style.width = '';
  c.style.height = '';
  await frames(6);
  s = st();
  step('resize back', s.size[0] === Math.round(innerWidth * devicePixelRatio), `${s.size}`);

  // Touch: a finger switches to the touch layout (the dock, larger points), a tap uses the
  // tool, two fingers orbit and pinch, three pan, a two-finger tap undoes, and the dock's
  // buttons take taps; a mouse press brings the mouse layout back.
  window.vxr.open(new Uint8Array(await (await fetch('scene.vox')).arrayBuffer()), 'island.vox');
  await frames(6);
  const touch = (type, id, x, y) => c.dispatchEvent(new PointerEvent(type, {
    clientX: x, clientY: y, button: type === 'pointermove' ? -1 : 0, buttons: type === 'pointerup' ? 0 : 1,
    pointerId: 10 + id, pointerType: 'touch', isPrimary: id === 0, bubbles: true, cancelable: true,
  }));
  const tap = async (x, y) => { touch('pointerdown', 0, x, y); await frames(1); touch('pointerup', 0, x, y); await frames(); };
  const fingers = async (from, d, steps = 16) => {
    from.forEach(([x, y], i) => touch('pointerdown', i, x, y));
    await frames(1);
    for (let k = 1; k <= steps; k++) {
      from.forEach(([x, y], i) => touch('pointermove', i, x + d[i][0] * k / steps, y + d[i][1] * k / steps));
      await frames(1);
    }
    from.forEach(([x, y], i) => touch('pointerup', i, x + d[i][0], y + d[i][1]));
    await frames();
  };
  const tapAt = async (name) => { const [x, y] = window.vxr.hit(name); await tap(x, y); };
  let v = st().voxels;
  await tap(mx, my);
  s = st();
  step('a finger switches to the touch layout and a tap adds one voxel', s.touch && s.voxels === v + 1 && !!at('dock'), JSON.stringify([s.touch, s.voxels - v]));
  touch('pointerdown', 0, mx, my); touch('pointerdown', 1, mx + 80, my); await frames(1);
  touch('pointerup', 0, mx, my); touch('pointerup', 1, mx + 80, my); await frames();
  step('a two-finger tap undoes', st().voxels === v, `${st().voxels - v}`);
  s = st();
  await fingers([[mx - 60, my], [mx + 60, my]], [[120, 0], [120, 0]]);
  let s2 = st();
  step('two fingers orbit and draw nothing', Math.abs(s2.cam[3] - s.cam[3]) > 0.1 && near(s2.cam[5], s.cam[5]) && s2.voxels === v, JSON.stringify([s.cam, s2.cam]));
  await fingers([[mx - 60, my], [mx + 60, my]], [[-80, 0], [80, 0]]);
  s = st();
  step('a pinch zooms', s.cam[5] < s2.cam[5] * 0.85 && near(s.cam[3], s2.cam[3]), `${s2.cam[5]} -> ${s.cam[5]}`);
  await fingers([[mx - 80, my], [mx, my], [mx + 80, my]], [[0, 100], [0, 100], [0, 100]]);
  s2 = st();
  step('three fingers pan', s2.cam.slice(0, 3).some((x, i) => Math.abs(x - s.cam[i]) > 0.5) && near(s2.cam[3], s.cam[3]), JSON.stringify([s.cam, s2.cam]));
  await tapAt('tool-erase');
  step("the dock's buttons take taps", st().tool === 'Erase' && st().voxels === v, st().tool);
  await tapAt('tool-add');
  await tapAt('dock-color');
  step("the dock's colour opens the palette", st().paletteOpen && !!at('palette'), JSON.stringify(st().paletteOpen));
  await tapAt('edit-color');
  const [hx, hy] = window.vxr.hit('field-hex');
  touch('pointerdown', 0, hx, hy);
  await frames(2);
  const ime = document.getElementById('ime');
  const unfocused = window.vxr.wants_keyboard() && document.activeElement !== ime;
  touch('pointerup', 0, hx, hy);
  const focused = document.activeElement === ime;
  await frames();
  step('a tap on a text field focuses the hidden field inside the tap, not before', st().colorEdit && unfocused && focused, JSON.stringify([st().colorEdit, unfocused, document.activeElement?.id]));
  touch('pointerdown', 0, hx, hy);
  const kept = document.activeElement === ime;
  await frames(2);
  const held = document.activeElement === ime;
  touch('pointerup', 0, hx, hy);
  await frames();
  step('a finger on the focused text field keeps the hidden field focused', kept && held && document.activeElement === ime, JSON.stringify([kept, held, document.activeElement?.id]));
  for (let i = 0; i < 2 && st().colorEdit; i++) await key('Escape');
  step('Escape leaves the field and closes the colour editor', !st().colorEdit, JSON.stringify(st().colorEdit));
  await tapAt('dock-color');
  await click(mx, my);
  s = st();
  step('a mouse press brings back the mouse layout', !s.touch && s.voxels === v + 1 && !at('dock'), JSON.stringify([s.touch, s.voxels - v]));
  return out.join('\n');
}
