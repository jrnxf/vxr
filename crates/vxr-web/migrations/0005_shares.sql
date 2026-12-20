-- Public links: one row per published scene, its snapshot in R2 under
-- <user_id>/~share/<id>/<rev>.vox and its poster (a PNG) beside it as <rev>.png. `~` is not in a
-- project id, so the keys never meet a project's, and deleting the account clears them with the
-- rest of `<user_id>/`. `project` is the project the snapshot was taken from (its library id,
-- or this device's id for a scene not in the library), one link per project. `rev` is fresh on
-- every update. `copy` shows "Open a copy" on the page. `blocked` is the owner's takedown:
-- the link answers 410. Snapshots count against the account's limit with its projects.
create table share (
  id text primary key,
  user_id text not null references "user" ("id") on delete cascade,
  project text not null,
  name text not null,
  rev text not null,
  size integer not null,
  poster integer not null default 0,
  copy integer not null default 1,
  blocked integer not null default 0,
  created_at integer not null,
  updated_at integer not null,
  unique (user_id, project)
);
