# CI Budgets (Step 4.5)

This project enforces **bundle** and **runtime** budgets in CI.

## Bundle budgets

`src/ui/scripts/check-budgets.mjs` (`npm run budget:bundle`) puts every built JS/CSS asset into exactly one category and checks the Brotli total of each:

- **INITIAL** – what the page loads before it can start: everything `dist/index.html` references (entry script, `modulepreload` links, stylesheets) plus the transitive static imports of those scripts.
- **LAZY** – all other non-worker chunks, fetched on demand through `import()` (Monaco and its language modes).
- **WORKERS** – `*.worker*.js` (only Monaco's base `editor.worker`; language workers are not shipped).

**Defaults (Brotli, in bytes; 1 kB = 1000 bytes):**

- INITIAL ≤ **150 000** (150 kB)
- LAZY total ≤ **1 000 000** (1.0 MB)
- WORKERS total ≤ **70 000** (70 kB) – about 20 % above the base editor worker (about 58 300); any language worker coming back fails it

The report prints the exact byte counts and, for readability, sizes in binary units (1 KiB = 1024 bytes).

A chunk that the entry imports statically counts as INITIAL, whatever its name: importing Monaco eagerly puts about 660 kB onto the initial load and fails the budget.

The limits live in the script; override them for an experiment via environment variables (bytes):

```bash
INITIAL_BROTLI=150000
LAZY_TOTAL_BROTLI=1000000
WORKER_TOTAL_BROTLI=70000
```

## Runtime budgets (E2E)

E2E tests under `src/ui/e2e/budgets.spec.ts` verify (Chromium only – the thresholds are calibrated for it):

1. **First mount time** – measured by `performance.measure('app-init')` in `main.ts` when `?budget=1` is present.
2. **Virtualization smoothness** – with a 25k item file tree, we assert the virtualized DOM rows are ≤ 600 (structural proxy for smoothness).

Env overrides:

- `BUDGET_INIT_MS` (default **1500** ms)
- `BUDGET_VTREE_MS` (default **3000** ms)

> Local runs on Apple Silicon can use stricter values, e.g.
> `BUDGET_INIT_MS=200 npm run test:e2e:budgets`

## The window of the tree (Rust)

What a click or a scroll in a huge project may cost on the host is checked structurally, not by time: `snapshot_of_a_huge_expanded_project_is_bounded_by_the_window` (`src/app/view_model/windowing_tests.rs`, part of `cargo test`) asserts for 500,000 expanded files that such an update rebuilds no rows, recounts no selection and sends a snapshot of the size of the window. It prints its times and asserts none of them: a time on the wall clock fails on a runner whose cores are busy (a budget of 100 ms once did, for a quarter of a millisecond of work).

The times have a budget of their own, run on request and in a release build. It is not part of CI:

```bash
cargo test --release -p context-file-concat --lib \
    updates_of_a_huge_project_stay_within_their_time_budget -- --ignored --nocapture
```

Each update takes well under a millisecond there; the budget is 50 ms for the fastest of five attempts.

## How to run locally

```bash
cd src/ui
npm ci
npm run build
npm run budget:bundle

# E2E budget tests (use the same Playwright setup)
npx playwright install --with-deps chromium
npm run test:e2e:budgets
```

## Boot-Sequenz (Mermaid)

```mermaid
sequenceDiagram
  autonumber
  actor Tester as Playwright/E2E
  participant Browser
  participant HTML as index.html
  participant Main as src/ui/src/main.ts
  participant Budget as $lib/dev/budget.ts
  participant Shim as $lib/dev/e2eShim.ts
  participant Bridge as $lib/dev/e2eBridge (opt.)
  participant IPC as Window IPC handlers
  participant Svelte as Svelte mounts
  participant Editor as $lib/modules/editor
  participant Keys as $lib/modules/keyboard
  participant Backend as post("initialize")

  Browser->>HTML: Lade HTML + early theme bootstrap
  HTML->>Main: Lade ES Module (main.ts)

  rect rgb(245,245,245)
    Main->>Budget: isBudgetMode()?
    alt budget=1
      Main->>Budget: markScriptStart()
      Main->>Budget: scheduleEarlyReadyFallback()<br/>(queueMicrotask → __APP_READY=true, marks)
    else
      note right of Budget: Budget-Pfad inaktiv
    end
  end

  Main->>Shim: ensureE2EShim(appState.set, getState)
  alt E2E erlaubt (dev | ?e2e=1 | __PW_E2E)
    Main->>Shim: installE2EBridgeIfAllowed()
    Shim-->>Bridge: dynamic import + install()
  else
    note over Shim,Bridge: Kein Bridge-Import in normaler Prod-Nutzung
  end

  Main->>Svelte: mount(App, Header, Sidebar, FileTree, PreviewPanel, Footer)
  Main->>IPC: attachWindowIPCHandlers(window)

  par DOM ready
    HTML-->>Main: DOMContentLoaded (oder readyState != "loading")
    Main->>Main: initialize()
  and E2E
    Tester-->>Shim: __e2e.store.setAppState(...)
  end

  rect rgb(245,245,245)
    alt budget=1
      Main->>Budget: markInitStart()
    end
    Main->>Editor: initEditor(cb)
    Editor-->>Main: Monaco ready
    Main->>Keys: setupGlobalKeyboardListeners()
    Main->>Backend: post("initialize")
    Main->>Main: beforeunload cleanup
    alt budget=1
      Main->>Budget: markReadyAndMeasureOnce()
    end
  end

  note over Tester,Main: E2E wartet deterministisch auf __APP_READY bzw. __e2e.store

  rect rgb(235,245,255)
    participant Rust as Rust/WebView Backend
    Rust-->>IPC: window.render(...) / updateScanProgress(...) / showPreviewContent(...)
    IPC->>Svelte: appState.set()/update → reaktives UI
  end
```
