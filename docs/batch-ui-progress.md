# Batch interface implementation

## Agreed scope

- Keep the native Rust/egui application and existing raster encoders.
- Replace the landing/editor-first flow with a dark batch table and settings panel, using the preview's pink accent.
- Accept dropped images and recursively imported folders.
- Open the existing comparison editor from a Preview button; share settings in both views.
- Preserve imported folder names, relative subdirectories and original filenames.
- Changing output format changes only the extension. Existing destinations are skipped.
- In original-format mode, GIF/BMP/TIFF are skipped with an explanation.
- Use only the existing native compression pipeline. SVG input supports preview
  and raster conversion; original SVG output is skipped. Node.js/SVGO were
  removed at the user's request on 2026-12-06.

## Progress

1. [x] Inspect current implementation and agree on scope.
2. [x] Preserve import roots, output tree and filenames; use native encoders only.
3. [x] Implement the dark batch table and settings.
4. [x] Connect comparison preview to shared settings.
5. [x] Build, test and capture the updated interface.

## Verification

The earlier SVGO verification below records the initial implementation. It is
superseded by the 2026-12-06 removal described below.

- Internationalization: all 3 unit tests and the documentation test pass.
- Added regression cases for original-format resolution, Unicode folder trees,
  exact filenames, collisions, cancellation and SVGO.
- VS 2022 includes CMake 3.31.6 and Ninja. Trial confirmed that the pinned
  vcpkg needs CMake 4.4's JSON STRING_ENCODE. Downloaded CMake 4.4 into
  `target/build-tools`, verified its pinned SHA-512, and reuse VS's Ninja.
  Native source downloads use port 7899.
- Standalone SVGO smoke test: 13,542 bytes to 10,870 bytes, using system Node.js.
- Further Cargo downloads will use the build-local rsproxy configuration.
- All native libraries are built successfully. AOM's exact pinned commit was
  fetched with `--depth=1`, avoiding its full history. Reused Git's existing Perl
  via the build-local PATH rather than downloading Strawberry Perl.
- `cargo check --workspace --all-targets --features screenshot --locked --offline` passes.
- `cargo test --workspace --all-targets --features screenshot --locked --offline -- --include-ignored`:
  26 tests passed, including the real system-Node SVGO test and bidirectional
  settings synchronization. No ignored or failing tests in this run.
- `cargo clippy --workspace --all-targets --features screenshot --locked --offline -- -D warnings`
  and `cargo fmt --all -- --check` pass.
- Native startup testing found an access violation in primary graphics-backend
  initialization on this machine. Windows now defaults to the existing wgpu GL
  backend; explicit WGPU_BACKEND choices remain supported. Startup with no backend
  override and real Chinese UI captures succeeded.
- SVG optimization preserves its orientation; inherited raster rotation does not
  rotate only one half of the SVG comparison. SVG rotation controls are disabled
  in original-format mode.
- DLL inspection shows only Windows system libraries; Node.js is not bundled.

## Follow-up: preview navigation and shared appearance

- Remove the preview's left file drawer/menu entry; image management stays on the batch page.
- Reserve a navigation row with an explicit pink Back to batch button at the top left, so preview panels cannot cover it; retain Escape.
- Reuse the preview's off-black and hot-pink palette for the main page, including inputs, selections and sliders.
- Verify the top-left return button with real pointer press/release events at the minimum window size.
- Confirmed that the viewport must use the remaining available rectangle after
  allocating navigation; a full-window drag target intercepts navigation clicks.
- All 26 tests, Clippy and formatting checks pass. Both updated views were
  captured successfully in the native Windows application.

## Review artifacts

- Latest runnable debug preview: `target/dist/squoosh-desktop-language-fixed.exe`.
  Earlier preview executables were left intact for any running user session.
- Main interface screenshot: `target/batch-ui-dark.png`.
- Comparison screenshot: `target/preview-ui-navigation.png`.
- Test inputs: `target/qa-input/`; output test folder: `target/qa-output/`.
- The separate download-accelerator skill was created under the user's Codex
  skills directory; it does not add any runtime dependency to this project.

## Follow-up: remove Node.js and SVGO (2026-12-06)

- Removed the subprocess adapter, bundled JavaScript, pnpm build tooling,
  translation messages and SVG optimizer packaging/license entries.
- Retained resvg preview, vector-aware resizing and native JPEG/PNG/WebP/AVIF
  conversion. Original-format SVG compression is explicitly unavailable and
  batch jobs skip it with a format-selection message.
- Replaced the Node.js test with a native SVG conversion regression covering
  every output codec and original-format batch skipping.
- All 26 tests pass with no ignored tests; Clippy with warnings denied and
  formatting checks pass. Native SVG-to-WebP comparison starts and captures
  successfully (`target/svg-native-preview.png`).
- New executable: `target/dist/squoosh-desktop-native.exe`, 77,867,008 bytes;
  previous dark build was 78,923,264 bytes. Older preview binaries remain
  available for existing user sessions and still reflect their older behavior.

## Follow-up: language menu font regression (2026-12-06)

- The rewritten batch ComboBox installed only the selected language's fonts,
  so English removed the fallback fonts needed by other menu labels.
- Reuse the existing language picker, which loads all supported scripts when
  opened and retains those fonts when switching languages.
- Regression test opens the actual shared picker with pointer events and checks
  available Chinese/Japanese/Korean/Vietnamese menu glyphs after Chinese and
  English font installations. This focused test passes.
- All 27 tests, Clippy with warnings denied, formatting and diff whitespace
  checks pass. English startup capture succeeds. Updated executable:
  `target/dist/squoosh-desktop-language-fixed.exe`.
