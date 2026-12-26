# Contributing to rosier-meta-indexer

Thanks for your interest in rosier-meta-indexer, an independent fork of [nao1215/rosier](https://github.com/nao1215/rosier) with AI generation metadata indexing, structured search, tagging, and local model management.

## Design principles

- **Read-only media library**: Original media files on disk are never moved, renamed, modified, or deleted.
- **Fast on large libraries**: Keep in-memory filtering and scrolling responsive on large collections.
- **Local-first privacy**: External network features (such as Civitai model sync) stay opt-in and off by default.

## Before you open a pull request

- A clear bug fix can go straight to a pull request.
- For a larger feature, open an issue first to align on design and scope.
- [docs/development.md](docs/development.md) explains how to build and run the test suite.
- Please ensure `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `cargo fmt --all -- --check` pass before submitting.
