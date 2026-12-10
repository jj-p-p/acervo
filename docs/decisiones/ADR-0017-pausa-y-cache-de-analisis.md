# ADR-0017: pause, analysis cache and activity log

Status: accepted. Date: 2026-10-28. Complements ADR-0007 and ADR-0013.

## Context

Analyzing about 95,000 photos and videos (about 500 GB on mechanical drives) takes hours.
Until now, analysis, import and Eliminar clones (Delete clones) could only be cancelled, and
if the app was closed halfway through the analysis, analyzing again started from scratch:
everything was re-read and re-hashed. The user wants to be able to pause long jobs (for
example, to use the drive for something else), not lose work when closing the app, and see
what the import is doing.

## Decision

### Job control: cancel, pause and log

`Cancel` goes from being an atomic flag to `JobControl` (`acervo-core::model`), which keeps
`load`/`store` with the same meaning and adds:

- **Pause** with `Mutex<bool>` + `Condvar`. Whoever is working calls `wait_if_paused()` before
  starting each file; it returns `false` if cancelled. Cancelling notifies whoever is waiting,
  so cancelling while paused ends immediately. There are no timed waits: the notification is
  ordered with the lock.
- **Activity log**: an optional sink (`set_log_sink`) to which the core sends `info`/`warn`/
  `error` lines. Without a sink, the lines are discarded.

Where the pause is honored, always **between files**:

| Job | Pause point | What finishes before stopping |
|---|---|---|
| Scan | before each folder | nothing |
| Analysis | readers, before reading each file; CPU threads, before processing each one | each reader's read in progress |
| Import | before each operation (since ADR-0018, before each unit of each thread) | the copy or move in progress, with its verification and its closing in the journal |
| Eliminar clones (prepare and delete) | before each file | the move or deletion in progress, with its verification |

The byte-by-byte comparison of duplicates and the computation of similar ones are not paused:
they are short compared to reading. Undo and date adjustment are not either (they had no
cancellation).

In the application, `job_pause` and `job_resume` change the pause of the running job, note it
in the log and re-emit the last `job-progress` with `paused: true/false`; every progress
update carries that field. Starting a job clears the pause. In the interface, next to Cancel
there is a Pause/Resume button (`Pausar`/`Reanudar`) and the progress says "En pausa"
(Paused).

### Remaining time with pauses

`src/lib/eta.ts` treats a progress update with `paused` as an explicit pause: the remaining
time becomes "En pausa", the speed is not shown, paused time counts neither as work nor as
elapsed, and on resume the speed is measured again from that moment. This way an hour-long
pause does not sink the speed or inflate the estimate.

### Persistent analysis cache

`acervo-core::analysis_cache` stores in `%LOCALAPPDATA%\Acervo\cache\analisis.db` (next to the
thumbnails) the result of each analyzed file: hash, full metadata, metadata error, dHash,
thumbnail measurements and whether it had a thumbnail.

- **Key**: normalized path (`scan::path_key`: absolute, lowercase, `\`) plus size and
  modification date. If any of the three changes, the file is re-read. A file without a
  modification date is not stored.
- **Hit**: it is taken from the cache without opening the file. It is discarded (and re-read)
  if the entry cannot be read or if it had a thumbnail and the thumbnail is no longer in the
  thumbnail cache. The Sony XML date is always re-read (it is a separate, small file).
  `content_id` never comes out of the cache: `dedupe` assigns it in each analysis.
- **Incremental writing**: results are written in transactions of 256 or every 5 s, in WAL
  mode. An abrupt close loses at most the last batch. Cancelling also saves what was done.
  Files that could not be read are not stored: they are retried.
- **Robustness**: a damaged file or one with an unknown schema is deleted and created again
  (it is an app-owned file, only an optimization). A different version of the core or of
  `ANALYSIS_REV` empties the entries, so that a change in how metadata is read or the dHash
  is computed never uses old data. If the cache cannot be opened, analysis proceeds without
  it.
- **Progress**: the totals of the analysis stage count only what is read; hits are reported in
  the log. This way the remaining time measures real work.
- **Encoding**: metadata is stored as JSON written by hand in the core (`acervo-meta` does not
  depend on serde, and stays that way). A test goes through all the formats, date sources and
  fields.

**The cache is only an optimization of the analysis.** It changes no verification:

- Import copies to `.acervo-parcial`, re-hashes the copy and compares it with the analysis
  hash; on the same volume, it renames and re-hashes the destination. If the source changed
  without changing size or date (the only thing the cache does not see), the verification
  fails and that file is not imported (test
  `importing_from_a_cached_analysis_still_verifies_every_copy`).
- Moving between volumes compares byte by byte against the source before deleting it.
- `dedupe` confirms every duplicate byte by byte, whether the hash comes from the cache or
  not.
- Eliminar clones compares byte by byte against the master when preparing and again when
  deleting.

A plan made with the cache is identical to one made without it (test
`plans_with_and_without_the_cache_are_identical`, on the realistic world of the end-to-end
tests).

### Resuming after a close

- **Analysis**: analyzing the same folders again takes everything already analyzed from the
  cache and reads only what was missing or changed.
- **Import**: the journal (ADR-0007) already covers a close halfway through: when the library
  is opened, pending operations are completed or reverted. To finish the import, import again
  from the same folders: the analysis comes from the cache and what was already imported
  remains as "ya en la biblioteca" (already in the library; compared byte by byte), so only
  what was missing is brought in. In move mode, what was already moved is no longer in the
  source.

### Activity log

Each long job (analysis, import, Eliminar clones) installs a log sink while it lasts:

- **What is logged**: start with folders and mode; drives and readers; files analyzed or taken
  from the cache (the latter in a summary line); errors with path and reason; duplicates and
  similar ones found; each file copied or moved and verified; sources removed or kept;
  prepared and deleted; pause, resume and cancellation; final summary. **Never** the content
  of a file; paths yes (everything is local).
- **File**: one per job in `%LOCALAPPDATA%\com.kakas.acervo\registros\`, next to the
  diagnostic log, named `YYYY-MM-DD HH.MM.SS <job>.log` in local time. The last 20 are kept;
  rotation only touches `.log` files in that folder.
- **Interface**: the `job-log` event carries batches every 200 ms. If more than 2000 lines
  accumulate in an interval, the last ones go with a notice of how many were omitted (the file
  has all of them). The collapsible "Registro" (Log) panel keeps the last 2000 lines, follows
  the end unless the user has scrolled up to read, and has the filter "Solo errores y avisos"
  (Only errors and warnings). The button "Abrir carpeta de registros" (Open logs folder) calls
  `logs_open_folder`, which opens the folder from Rust: the interface needs no new
  permissions.

## Consequences

- Pausing never leaves a file half done: the operation in progress finishes with its
  verification and its record in the journal.
- Analyzing again after cancelling or closing the app costs seconds for what did not change,
  instead of hours.
- The cache takes a few hundred bytes per file (tens of MB for 100,000 files). Entries for
  files that no longer exist are not cleaned up; if needed, the file can be deleted without
  losing anything.
- A file modified without changing size or modification date is taken from the cache with old
  data; the import detects it and does not import it. This was accepted over storing a file
  identifier, which does not change that case.
- No new dependencies: `rusqlite` and `serde_json` were already in the core.
- Tests: pause and cancellation of the control (`model.rs`), of the analysis
  (`pipeline/io_tests.rs`) and of the import (`tests/exec_pause.rs`), all with bounded waits;
  cache (`analysis_cache/tests.rs`, `tests/e2e_cache.rs`); log batching, cap and rotation
  (`src-tauri/src/activity/tests.rs`); remaining time under pause and log in the interface
  (`eta.test.ts`, `activityLog.test.ts`).

## Long jobs visible outside their screen (2026-10-29)

- While a long job holds `begin_job` (analysis, import, undo, free up, verify) the computer
  does not go to sleep: the job guard calls
  `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` on the job thread and resets
  it when released, also if the job panics (`src-tauri/src/power.rs`). Video conversions that
  the user waits for in the viewer do the same. The Win32 function is used directly, with no
  new dependencies.
- Progress is visible with the window minimized: percentage on the taskbar button
  (`set_progress_bar`, in pause with the "Paused" state) and in the title, "42 % · Importando ·
  Acervo" (`src-tauri/src/taskbar.rs`, with the same stage weights as the interface). The
  window is only touched when what is displayed changes, and when finished it goes back to
  "Acervo".
- In the interface, the running job lives outside the screens (`src/jobStore.ts`): the sidebar
  shows the progress next to the job's section, "Cambiar de biblioteca" (Switch library) is
  disabled while it runs and Cancel asks for confirmation after one minute of work, explaining
  what remains done.
