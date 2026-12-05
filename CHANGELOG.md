# Changelog

All notable changes to Squoosh Desktop. Versions follow [Semantic Versioning](https://semver.org).

## [0.1.2] - 2026-12-06

### Added

- A dark batch screen with pink accents, image and folder import, per-file status, output sizes and compression savings. Drop files or folders into the window to add them.
- Original-format batch compression for JPEG, PNG, WebP and AVIF, preserving filenames and extensions. Imported folders retain their root folder and nested directory structure in the selected output folder.
- A Preview button that opens the comparison editor with shared compression settings and per-image overrides.

### Changed

- Existing output files are skipped with an explanation instead of being renamed with numbered suffixes. Explicit format conversion changes only the filename extension.
- File management and output settings are on the batch screen. The comparison editor has a dedicated Back to batch button at the top left and supports Escape navigation.
- Windows rendering defaults to the existing OpenGL backend. Explicit `WGPU_BACKEND` choices continue to support Direct3D 12/WARP and Vulkan.
- SVG input uses the existing native preview and raster conversion pipeline; original-format SVG, GIF, BMP and TIFF jobs request an explicit output format.
- Updated usage documentation and batch interface translations, including Simplified Chinese labels.

### Fixed

- Preview navigation no longer competes with the full-window image drag region for pointer input.
- Language names retain their required fonts after switching to English, preventing Chinese, Japanese, Korean and Vietnamese menu entries from displaying missing-glyph boxes.
- Avoided a Windows startup crash observed during primary graphics-backend initialization.

## [0.1.1] - 2026-09-24

### Added

- The interface is translated into 17 languages: English, French, German, Spanish, Italian, Portuguese (Brazil), Dutch, Polish, Russian, Ukrainian, Turkish, Indonesian, Vietnamese, Chinese (Simplified and Traditional), Japanese and Korean. Codec settings and error messages are translated too.
- The app follows the system language. You can change it from the language menu on the welcome screen and in the image list, or with the `SQUOOSH_LANG` environment variable. The choice is remembered.
- Chinese, Japanese, Korean and Vietnamese are displayed with a font already installed on the system.
- The Windows installer is available in 12 languages, and the Linux desktop entry is translated.

### Changed

- The README and the documentation are in English, with screenshots.
- Button labels shrink to fit when a translation is long.

## [0.1.0] - 2026-09-23

First release: native port of Squoosh for Debian 13, Arch Linux and Windows 10/11, with MozJPEG, OxiPNG, WebP and AVIF encoders, side-by-side comparison, resize, palette reduction and batch conversion.

[0.1.2]: https://github.com/hunter-gunter/squoosh-desktop/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/hunter-gunter/squoosh-desktop/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/hunter-gunter/squoosh-desktop/releases/tag/v0.1.0
