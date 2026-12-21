# 09: The embed tag and the brick format are a written, stable contract

**What to build:** a web developer can rely on `<voxel-scene>`, its files and the `.vxrb` format. A later vxr release does not break a page that holds an old export.

**Blocked by:** 02

**Status:** ready-for-agent

- [ ] The wasm and glue file names carry a version or hash.
- [ ] A `data-base` attribute overrides where the files load from.
- [ ] `src` is an observed attribute: a change loads the new scene.
- [ ] The viewer frees its GPU objects when the element leaves the page.
- [ ] A missing `src` shows a clear note.
- [ ] A doc in `docs/` names the tag, `src`, `alt`, `poster`, `data-base`, the three events and their detail, and the file layout (3 files in the Embed folder, and the viewer at `/embed/v1/`).
- [ ] The same doc states the `.vxrb` rules: readers accept version 1 for good, and tagged sections may follow the core data, which old readers skip.
- [ ] The embed check covers the new behaviour.
