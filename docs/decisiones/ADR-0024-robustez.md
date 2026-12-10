# ADR-0024: robustness against live jobs, abrupt closes and failing codecs

Status: accepted. Date: 2026-10-29. Complements ADR-0007, ADR-0010, ADR-0017, ADR-0018 and
ADR-0021.

## Context

A read-only audit found paths through which Acervo could lose track of an original, freeze the
window or crash without leaving a record:

- Reopening, creating or closing a library with a job in progress ran recovery (ADR-0007) on
  that live job: it could leave an original moved inside the library without its item or
  delete an `.acervo-parcial` that was being written.
- Recovery's serious alerts (a deleted source whose copy is missing or does not match) only
  went to `eprintln!`, which is not visible in the published version.
- After a serious error halfway through an import, the same plan, already partially executed,
  was offered again; the import session also did not know which library it belonged to.
- Synchronous commands (window thread) waited on the database or did heavy work.
- No time cap for WIC and the Shell, no pixel cap, one thread per protocol request and panics
  that silently killed background threads. An access violation inside a codec closed the app
  without a trace and, on restart, it crashed again with the same file.

## Decision

### 1. One library, one instance (core)

`Library` holds an exclusive lock on `.acervo/lock` (`File::try_lock`, which on Windows is
`LockFileEx`) while it lives. `Library::open` and `Library::create` fail with `Error::Locked`
if another instance holds it, before opening the database and recovering. In the app, opening,
creating and closing reserve the job (`begin_job`): with one in progress they refuse with a
clear message. When opening, the current library is released first and it waits up to 15 s for
the worker or the protocol to release the previous instance.

### 2. Recovery is visible

`LibraryInfo` carries the recovery report (`recovery`) when there are alerts or problems; the
interface shows a blocking dialog with a short text and the list (up to 8; the rest remains in
`registro.log`). Everything recovery did is noted in `registro.log`.

### 3. Interrupted import

A serious error after the batch was created returns `Error::Interrupted`: before that, with all
threads finished, the same recovery as on opening is run to close the batch. The app does not
restore the plan in that case (it does when the error came before starting) and the interface
goes back to the source step with the error in view. The session stores the root and the
generation of the library opening; a plan is never executed in another one.

### 4. Nothing heavy on the window thread

The commands of the import session, `video_status`, `video_cancel`, closing the library and
saving settings are asynchronous (`spawn_blocking`). Free space is cached for 30 s. A test
reviews the code and fails if a synchronous command touches the database, the library or the
session. The protocol looks up review files by hash with an index, not by walking the
analysis.

### 5. Codecs with caps

- WIC and the Shell run on their own thread with a 90 s cap; past the cap the thread is
  abandoned and the file is left without a thumbnail. In the analysis this implies copying the
  content read for that thread (it cannot point to the caller's memory if it is abandoned).
- WIC rejects images of more than 250 MP before decoding them whole (unless the codec reduces
  them itself); it falls back to the embedded preview or to the Shell.
- The viewer's full resolution is lowered to 12000 px per side; a native image of more than
  64 MB is not loaded whole for zoom (the cached decoded version is served).

### 6. Abrupt closes and panics

- The worker marks `thumb_state`/`faces_state` as "in process" (3), committed, before decoding;
  when opening the library, what was left that way becomes failed. A codec that corrupts memory
  does not cause a crash loop at every startup.
- An unhandled exception filter (`SetUnhandledExceptionFilter`) writes to `registro.log` the
  code, address and module of a native crash before Windows closes the app.
- Panics: the worker survives a step that fails (it notes it, marks as failed what was in
  process and waits, with growing wait); the analysis turns a panic on one file into an error
  for that file and returns its reserved memory with a guard; the protocol always responds
  (500); the activity log and the video conversions do not die from a panic; the synchronous
  commands that remain return an error instead of closing the app.
- The published version carries line tables (`debug = "line-tables-only"`) so that the traces
  in `registro.log` say file and line. The PDB is not in the installer: it only carries what
  `bundle.resources` lists.

### 7. Bounded protocol

Two fixed thread pools (4 for previews, full resolution and faces; 8 for thumbnails and
video), at most two large decodings at a time and a single preparation per resource (the
second request waits and takes it from the cache). Every video response, whatever the shape of
the `Range`, is trimmed to a 4 MB block.

### 8. Fewer waits and less noise

- The face engine is created outside the lock that queries its state.
- Re-clustering faces loads the rejections once (before, one query per face and person) and
  does not run twice at the same time.
- `job-progress` events are limited to about 10 per second; stage changes, the end of the stage
  and the pause always get through, and when the job ends the last retained one is emitted.
- Errors that were previously discarded (failed thumbnails and faces with their reason,
  re-clustering) go to `registro.log`. A damaged configuration is set aside as
  `config.json.bad` and when saving it is synced to disk before replacing.

### 9. Interface

Each view has its own error boundary; Import resumes, when mounted again, the analysis or
import in progress or the pending plan (`app_state` returns `busyJob`, `busy` and
`hasSession`); an unhandled rejected promise shows a notice.

## What was not done

- An "attempting" mark in the analysis cache: the analysis is not retried on its own (the user
  starts it) and noting each file before reading it would cost a committed write per file. The
  native crash is left in `registro.log` with the culprit module.
- Serving the full resolution in parts: Tauri's protocol delivers the whole body; it is bounded
  by size.

## Verification

Automatic: library lock and failed-on-open (`library.rs`), interrupted import without orphans
(`tests/exec_import.rs`), panic per file in the analysis (`pipeline/io_tests.rs`), pixel cap
(`acervo-win/tests/imaging.rs`), time cap (`acervo-win/src/platform.rs`), ranges, thread pools,
semaphore and repeated requests (`protocol.rs`), progress limiter (`state.rs`), session with
owner and hash index (`session/tests.rs`), review of synchronous commands and job reservations
(`commands.rs`), description of native exceptions (`crashlog.rs`), damaged configuration
(`config.rs`), face rejections (`db/faces.rs`) and, in the interface, the recovery notice and
the rehydration of Import (`recovery.test.ts`, `importFlow.test.ts`).

`AppState` cannot be created in a test (it drags in the Tauri window and the test executable
does not load without the app manifest), so the worker facing a panic and the refusal to switch
libraries with a job in progress are verified by hand:

1. Open a test library, start a large analysis and press "Cambiar de biblioteca" (Switch
   library): the notice that a job is in progress appears and the library stays open.
2. With an import in progress, reload the window and press "Cambiar de biblioteca" again: it
   is refused the same way (the reservation lives in the backend, not on the screen).
3. During an analysis, reload the window (Ctrl+R in development): Import shows the progress
   again and, when finished, the plan.
