//! Static manifest of every bench.* operation.
//!
//! `list_operations` returns this verbatim so Claude can discover the
//! whole bench surface (fs, search, exec, git, patch, pg, memory, task)
//! without a network round-trip. Faithful port of operations.ts.

use serde::ser::{Serialize, SerializeMap, SerializeStruct, Serializer};

/// An ordered input schema. We serialize a slice of (name, type) pairs
/// as a JSON object rather than storing a map, because the manifest is
/// read top-to-bottom by a human and JSON.stringify in the TS original
/// preserved declaration order; a BTreeMap-backed serde_json::Map would
/// reorder the keys alphabetically.
struct InputSchema(&'static [(&'static str, &'static str)]);

impl Serialize for InputSchema {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        let mut map = ser.serialize_map(Some(self.0.len()))?;
        for (name, ty) in self.0 {
            map.serialize_entry(name, ty)?;
        }
        map.end()
    }
}

/// One bench subject with its input/output signature.
struct Operation {
    subject: &'static str,
    description: &'static str,
    input: InputSchema,
    output: &'static str,
}

impl Serialize for Operation {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        // Field order subject/description/input/output mirrors the TS
        // object literal so the rendered manifest is byte-for-byte alike.
        let mut st = ser.serialize_struct("Operation", 4)?;
        st.serialize_field("subject", self.subject)?;
        st.serialize_field("description", self.description)?;
        st.serialize_field("input", &self.input)?;
        st.serialize_field("output", self.output)?;
        st.end()
    }
}

/// Input fields of an operation (None = unknown operation). The bench rejects other fields, so a
/// misspelt one (`key` for `keys`) is an error instead of being ignored silently.
pub fn input_fields(subject: &str) -> Option<Vec<&'static str>> {
    OPERATIONS.iter().find(|o| o.subject == subject).map(|o| o.input.0.iter().map(|(n, _)| *n).collect())
}

/// Render the manifest as the pretty-printed JSON array the tool returns
/// (2-space indent, matching JSON.stringify(OPERATIONS, null, 2)).
pub fn manifest_json() -> String {
    // Infallible: the manifest is static and contains only strings.
    serde_json::to_string_pretty(&OPERATIONS).expect("manifest serializes")
}

static OPERATIONS: &[Operation] = &[
    // -- fs --------------------------------------------------------
    Operation { subject: "bench.fs.allowed_roots", description: "List all allowed filesystem roots.", input: InputSchema(&[]), output: "{ roots: string[] }" },
    Operation { subject: "bench.fs.stat", description: "Stat a single path.", input: InputSchema(&[("path", "string")]), output: "{ path, kind, size, mtime, mode }" },
    Operation { subject: "bench.fs.list", description: "List directory entries.", input: InputSchema(&[("path", "string"), ("hidden", "boolean (optional)")]), output: "{ path, count, entries[] }" },
    Operation { subject: "bench.fs.tree", description: "Recursive directory tree.", input: InputSchema(&[("path", "string"), ("depth", "number (optional)"), ("hidden", "boolean (optional)"), ("include_heavy", "boolean (optional)")]), output: "{ path, root }" },
    Operation { subject: "bench.fs.read", description: "Read a file (text). Supports start/end/lines/tail.", input: InputSchema(&[("path", "string"), ("start", "number (optional)"), ("end", "number (optional)"), ("lines", "number (optional)"), ("tail", "number (optional)")]), output: "{ path, kind, content, total_lines, truncated }" },
    Operation { subject: "bench.fs.ocr", description: "Text from an image (screenshot, scan) via Apple Vision (macOS only; de+en). Optional crop in pixels, origin top-left (x, y, width, height together). Use instead of fetching images as base64.", input: InputSchema(&[("path", "string"), ("x", "number (optional)"), ("y", "number (optional)"), ("width", "number (optional)"), ("height", "number (optional)")]), output: "{ path, lines[], text }" },
    Operation { subject: "bench.fs.read_many", description: "Read multiple files in one call.", input: InputSchema(&[("paths", "string[]")]), output: "{ results: [{ path, ok, content }] }" },
    Operation { subject: "bench.fs.write", description: "Write / overwrite a file.", input: InputSchema(&[("path", "string"), ("content", "string")]), output: "{ path, bytes, status }" },
    Operation { subject: "bench.fs.append", description: "Append to a file.", input: InputSchema(&[("path", "string"), ("content", "string")]), output: "{ path, status }" },
    Operation { subject: "bench.fs.edit", description: "Find-and-replace in a file (unique match required by default).", input: InputSchema(&[("path", "string"), ("find", "string"), ("replace", "string"), ("expect_count", "number (optional, default 1, -1=any)"), ("dry_run", "boolean (optional)")]), output: "{ path, replacements, status }" },
    Operation { subject: "bench.fs.edit_many", description: "Several find-and-replace edits across one or more files, all or nothing: each edit sees the result of the previous ones; if any does not match, nothing is written.", input: InputSchema(&[("edits", "[{ path, find, replace, expect_count? (default 1, -1=any) }]"), ("dry_run", "boolean (optional)")]), output: "{ status, files_changed, edits[] }" },
    Operation { subject: "bench.fs.mkdir", description: "Create directory (with parents).", input: InputSchema(&[("path", "string")]), output: "{ path, status }" },
    Operation { subject: "bench.fs.move", description: "Move / rename.", input: InputSchema(&[("src", "string"), ("dst", "string")]), output: "{ src, dst, status }" },
    Operation { subject: "bench.fs.copy", description: "Copy a file.", input: InputSchema(&[("src", "string"), ("dst", "string")]), output: "{ src, dst, status }" },
    Operation { subject: "bench.fs.remove", description: "Delete a file or directory.", input: InputSchema(&[("path", "string")]), output: "{ path, status }" },
    Operation { subject: "bench.fs.project_info", description: "Detect project structure (git, package.json, etc.).", input: InputSchema(&[("path", "string")]), output: "{ path, git_root, git_branch, files[] }" },

    // -- search ----------------------------------------------------
    Operation { subject: "bench.search.search", description: "Search files by glob and/or regex content. Not .gitignore-aware: skips hidden entries and .git/node_modules/dist/.next/build/target unless include_heavy. A glob without '/' (\"*.rs\") matches file names at any depth; with '/' it matches the path relative to `path`.", input: InputSchema(&[("path", "string"), ("glob", "string (optional)"), ("pattern", "string (optional)"), ("case_insensitive", "boolean (optional)"), ("context", "number (optional, context lines)"), ("hidden", "boolean (optional)"), ("include_heavy", "boolean (optional)"), ("max_files", "number (optional, default 500)"), ("max_hits_per_file", "number (optional, default 100)")]), output: "{ root, files, results[] }" },

    // -- exec ------------------------------------------------------
    Operation { subject: "bench.exec.exec", description: "Run a command (blocking). Returns stdout/stderr/exit_code.", input: InputSchema(&[("command", "string"), ("cwd", "string"), ("args", "string[] (optional)"), ("env", "Record<string,string> (optional)"), ("stdin", "string (optional)"), ("timeout_seconds", "number (optional, default 60)")]), output: "{ exit_code, stdout, stderr, duration_ms }" },
    Operation { subject: "bench.exec.exec_start", description: "Start a long-running command. Returns session_id.", input: InputSchema(&[("command", "string"), ("cwd", "string"), ("args", "string[] (optional)"), ("env", "Record<string,string> (optional)"), ("stdin", "string (optional)")]), output: "{ session_id, status }" },
    Operation { subject: "bench.exec.exec_read", description: "Read buffered output from a streaming session. With wait_seconds it waits (max 50 s) until there is new output or the command has exited – use instead of sleep loops.", input: InputSchema(&[("session_id", "string"), ("wait_seconds", "number (optional, max 50)")]), output: "{ stdout_delta, stderr_delta, running, exit_code }" },
    Operation { subject: "bench.exec.exec_stop", description: "Terminate a streaming session (SIGTERM).", input: InputSchema(&[("session_id", "string")]), output: "{ session_id, status }" },
    Operation { subject: "bench.exec.which", description: "Resolve an executable name against $PATH.", input: InputSchema(&[("name", "string")]), output: "{ name, found, path }" },

    // -- git -------------------------------------------------------
    Operation { subject: "bench.git.status", description: "git status --porcelain.", input: InputSchema(&[("path", "string")]), output: "{ dir, branch, clean, entries[] }" },
    Operation { subject: "bench.git.diff", description: "git diff (or --cached).", input: InputSchema(&[("path", "string"), ("staged", "boolean (optional)")]), output: "{ dir, diff }" },
    Operation { subject: "bench.git.commit", description: "Stage + commit (optionally push).", input: InputSchema(&[("path", "string"), ("message", "string"), ("paths", "string[] (optional, specific files to stage)"), ("push", "boolean (optional)"), ("allow_empty", "boolean (optional)")]), output: "{ sha, summary, pushed }" },
    Operation { subject: "bench.git.push", description: "Push to remote.", input: InputSchema(&[("path", "string"), ("remote", "string (optional)"), ("branch", "string (optional)"), ("force_with_lease", "boolean (optional)"), ("tags", "boolean (optional)")]), output: "{ status, exit_code }" },

    // -- patch -----------------------------------------------------
    Operation { subject: "bench.patch.apply_patch", description: "Apply a unified diff.", input: InputSchema(&[("cwd", "string"), ("patch", "string"), ("check", "boolean (optional)"), ("strip", "number (optional, default 1)")]), output: "{ status, output }" },

    // -- postgres --------------------------------------------------
    Operation { subject: "bench.pg.query", description: "SELECT / row-returning SQL.", input: InputSchema(&[("sql", "string")]), output: "{ rows[], row_count }" },
    Operation { subject: "bench.pg.exec", description: "Non-row-returning SQL (INSERT/UPDATE/DDL).", input: InputSchema(&[("sql", "string")]), output: "{ rows_affected, status }" },
    Operation { subject: "bench.pg.reset", description: "Drop and recreate the demo database.", input: InputSchema(&[]), output: "{ status, database }" },

    // -- memory ----------------------------------------------------
    // Persistence lives in oosmem (in-process since 14.11.2026); the bench.memory.*
    // handlers in bench are thin adapters over its event model
    // (stream_id + trace). Events are immutable: no delete subject.
    Operation { subject: "bench.memory.write", description: "Append an event to a memory stream. Trace classifies the event as space (where), time (when), action (what was done), or unknown. Pass supersedes with the ids of events this one corrects or replaces: they drop out of search but stay in the stream history.", input: InputSchema(&[("stream_id", "number (positive integer)"), ("content", "string"), ("topic", "string (optional, <=200 chars)"), ("trace", "space|time|action|unknown (optional, default unknown)"), ("supersedes", "number[] (optional, event ids replaced by this one)")]), output: "{ event_id }" },
    Operation { subject: "bench.memory.search", description: "Semantic search across memory events. Optional stream filter restricts hits to one stream. Superseded events are hidden unless include_superseded.", input: InputSchema(&[("query", "string"), ("k", "number (optional, default 5)"), ("stream", "number (optional, stream filter)"), ("include_superseded", "boolean (optional)")]), output: "{ hits: [{ event, score }] }" },
    Operation { subject: "bench.memory.list", description: "List events in one stream, newest first. Optional before cursor returns the page older than the given event id.", input: InputSchema(&[("stream_id", "number (positive integer)"), ("limit", "number (optional, default 20)"), ("before", "number (optional, event id cursor)")]), output: "{ events[] }" },

    // -- handbook / context ----------------------------------------
    // The handbook is the *current* knowledge per repo (map, build, quirks,
    // conventions, open threads …): keyed entries that are replaced, not
    // appended. Stored in oosmem stream 2, each replacement supersedes the
    // previous event, so history is kept. repo "*" = applies to every repo.
    Operation { subject: "bench.context.brief", description: "FIRST CALL before working in a repo or folder: handbook (global + repo) in short form (key + first lines; fetch full entries with bench.handbook.get {repo, keys}) and the repo's active tasks with the latest hand-over in full. full=true returns all texts.", input: InputSchema(&[("repo", "string (absolute path, ~/path, or last path component)"), ("full", "boolean (optional, default false)")]), output: "{ repo, gerade_aktiv{agenten[], ohne_meldung[], worktrees[]}, global[{key, summary, chars}], handbook[{key, summary, chars}], active_tasks[{handoff, latest_notes}], hint }" },
    Operation { subject: "bench.handbook.set", description: "Create or replace one handbook entry (the previous version is superseded, history kept). Empty text removes the entry. Keep entries short and true; update them when something lasting changes.", input: InputSchema(&[("repo", "string (path, or \"*\" for all repos)"), ("key", "string (1-60 chars, e.g. map|build|quirks|conventions|open)"), ("text", "string")]), output: "{ repo, key, status: created|replaced|removed|unchanged, event_id, supersedes }" },
    Operation { subject: "bench.handbook.get", description: "Current handbook entries of one repo (or \"*\"), optionally only some keys.", input: InputSchema(&[("repo", "string"), ("keys", "string[] (optional, only these keys)")]), output: "{ repo, entries: [{ key, text, updated_at, event_id }] }" },
    Operation { subject: "bench.handbook.move", description: "Repo renamed or moved: current handbook entries of `from` are rewritten under `to` (entries already under `to` are kept), active and finished tasks are re-pointed.", input: InputSchema(&[("from", "string (old repo path)"), ("to", "string (new repo path)")]), output: "{ from, to, moved[], kept[], tasks }" },
    Operation { subject: "bench.handbook.history", description: "All versions of one handbook entry, newest first.", input: InputSchema(&[("repo", "string"), ("key", "string")]), output: "{ repo, key, versions[] }" },

    // -- task ------------------------------------------------------
    Operation { subject: "bench.task.start", description: "Start a new task.", input: InputSchema(&[("goal", "string"), ("repo", "string (optional)")]), output: "{ task_id, goal, started_at, status }" },
    Operation { subject: "bench.task.note", description: "Add a note to a task. kind=handoff: hand-over to the next session (context.brief shows the latest in full).", input: InputSchema(&[("task_id", "number"), ("kind", "hypothesis|finding|decision|question|observation|handoff"), ("text", "string")]), output: "{ id, task_id, kind }" },
    Operation { subject: "bench.task.link", description: "Link a task to an artefact.", input: InputSchema(&[("task_id", "number"), ("kind", "touched|produced|refers"), ("target", "string"), ("detail", "string (optional)")]), output: "{ task_id, kind, target, status }" },
    Operation { subject: "bench.task.finish", description: "Mark a task done or abandoned.", input: InputSchema(&[("task_id", "number"), ("outcome", "string"), ("status", "done|abandoned (optional, default done)")]), output: "{ task_id, status, outcome }" },
    Operation { subject: "bench.task.resume", description: "Resume the most recent active task (optional semantic query).", input: InputSchema(&[("query", "string (optional)")]), output: "{ found, task? }" },
    Operation { subject: "bench.task.show", description: "Show a task with all notes and links.", input: InputSchema(&[("task_id", "number")]), output: "{ task with notes[] and edges[] }" },
    Operation { subject: "bench.task.reembed", description: "Embed task notes that were stored without a vector (embedding model was missing), up to 500 per call.", input: InputSchema(&[]), output: "{ embedded, failed, still_missing, model }" },
    // -- instanzen (andere Benches, die sich hier melden) ------------
    Operation { subject: "bench.instanzen.liste", description: "Other benches that reported in to this one (usually the Mac): connected, paired but disconnected, or waiting for pairing (confirmed in the window). Reach a connected one with send_message target=<name>.", input: InputSchema(&[]), output: "{ instanzen: [{ name, id, gekoppelt, verbunden, version?, adresse?, seit, anfrage_code? }] }" },
    Operation { subject: "bench.instanzen.code", description: "One-time pairing code (10 minutes) for a machine without a screen: bench --ohne-oberflaeche --verbinden <url of this bench> --kopplung <code>.", input: InputSchema(&[]), output: "{ code, gilt_minuten, hinweis }" },
    Operation { subject: "bench.instanzen.entkoppeln", description: "Remove the pairing of another bench (name or id); a running connection is closed.", input: InputSchema(&[("name", "string")]), output: "{ name, id, status }" },

    // -- iam (IAM-Emulation der Bench: Dev-IdP, Benutzer, SCIM-Lieferung) --------------
    Operation { subject: "bench.iam.user_list", description: "Users of the bench IAM emulation (dev IdP, Postgres iam.users) – no password hashes.", input: InputSchema(&[]), output: "{ users: [{ id, email, username, groups, active }] }" },
    Operation { subject: "bench.iam.user_create", description: "Create a user in the bench IAM (instead of SQL). name = display name (default: email), groups default [oos-user]. SCIM targets get the user right away.", input: InputSchema(&[("email", "string"), ("password", "string"), ("name", "string (optional)"), ("groups", "string[] (optional)")]), output: "{ user, status }" },
    Operation { subject: "bench.iam.user_update", description: "Change a user (found by email): new_email, name (display name), groups, password – only the given fields.", input: InputSchema(&[("email", "string"), ("new_email", "string (optional)"), ("name", "string (optional)"), ("groups", "string[] (optional)"), ("password", "string (optional)")]), output: "{ user, status }" },
    Operation { subject: "bench.iam.user_set_active", description: "Lock (active=false) or unlock a user: no login at the dev IdP; SCIM targets get active=false/true at once.", input: InputSchema(&[("email", "string"), ("active", "boolean")]), output: "{ email, active, status }" },
    Operation { subject: "bench.iam.user_delete", description: "Delete a user; SCIM targets get DELETE.", input: InputSchema(&[("email", "string")]), output: "{ email, status }" },
    Operation { subject: "bench.iam.scim_target_list", description: "SCIM 2.0 targets the bench IAM delivers its users to (like Entra ID at a customer), with status of the last run. Tokens are never returned.", input: InputSchema(&[]), output: "{ targets: [{ name, url, token_gesetzt, ok, zuletzt, meldung, bericht, fehlversuche, naechster_lauf_s }] }" },
    Operation { subject: "bench.iam.scim_target_set", description: "Add or change a SCIM target: url = SCIM base, e.g. http://127.0.0.1:3020/scim/v2; token = bearer token (ephemerline: MCP scim_token_create); without token an existing target keeps its token. Delivers right away.", input: InputSchema(&[("name", "string"), ("url", "string"), ("token", "string (optional for an existing target)")]), output: "{ name, status, hinweis }" },
    Operation { subject: "bench.iam.scim_target_remove", description: "Remove a SCIM target (people already delivered stay there).", input: InputSchema(&[("name", "string")]), output: "{ name, status }" },
    Operation { subject: "bench.iam.scim_target_test", description: "Check a SCIM target: reachable, token valid (ServiceProviderConfig + one user query).", input: InputSchema(&[("name", "string")]), output: "{ name, ok, meldung }" },
    Operation { subject: "bench.iam.scim_sync", description: "Reconcile now like Entra (GET filter userName eq, then POST/PUT/PATCH active, DELETE what is gone) – all targets or one; returns the new status.", input: InputSchema(&[("name", "string (optional)")]), output: "{ targets[] }" },

    // -- tafel (wer macht was: parallele Agenten sehen einander) --------------
    Operation { subject: "bench.tafel.melden", description: "Report in before you change code, so parallel agents see each other: ordner = your git worktree (one worktree per agent), was = one sentence on what you work on, bereiche = optional path patterns (app/verwalten/**). Every later bench call with a path in that worktree keeps the report fresh (expires after 120 min without one); file writes are recorded. After a summary report again with the same name. Returns the others in the repo (gerade_aktiv) and tafel_hinweis on overlaps.", input: InputSchema(&[("ordner", "string (path in your worktree)"), ("was", "string (one sentence)"), ("name", "string (optional, default: worktree folder name)"), ("bereiche", "string[] (optional, path patterns relative to the worktree)"), ("task_id", "number (optional)")]), output: "{ name, ordner, repo, zweig, ablauf_min, tafel_hinweis[], gerade_aktiv, hinweis }" },
    Operation { subject: "bench.tafel.zeigen", description: "Who works where right now: reported agents (was, worktree, branch, changed files), folders written to without a report, and every git worktree with its uncommitted files. Without repo: all repos with activity. bench.context.brief contains the same for its repo (gerade_aktiv).", input: InputSchema(&[("repo", "string (optional)")]), output: "{ repo, agenten[], ohne_meldung[], worktrees[] } or { repos[], ablauf_min }" },
    Operation { subject: "bench.tafel.abmelden", description: "Remove your report when your work is done (name from bench.tafel.melden).", input: InputSchema(&[("name", "string")]), output: "{ name, status }" },

    Operation { subject: "bench.task.search", description: "Semantic search across task notes.", input: InputSchema(&[("query", "string"), ("n", "number (optional, default 5)"), ("include_finished", "boolean (optional)")]), output: "{ results[] }" },
];
