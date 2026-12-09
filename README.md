# Rust Systems Lab

[![CI](https://github.com/vo1dfull/rust-systems-lab/actions/workflows/ci.yml/badge.svg)](https://github.com/vo1dfull/rust-systems-lab/actions/workflows/ci.yml)

A practical workspace for learning Rust through experimentation and systems-level projects.

## Projects

| Project | Description | Language |
|---|---|---|
| [sizehound](sizehound/) | Finds what is eating your disk. An interactive space analyzer and file finder in one small program. On Windows it can skip the operating system's file listing and **decode the NTFS file table straight from the raw drive** | Rust |

[![sizehound showing a folder list next to a treemap](sizehound/docs/img/browse.svg)](sizehound/)

*Drawn by the real interface from made-up files.*

More projects and experiments will be added here as they develop.

## Try it

[Download sizehound](https://github.com/vo1dfull/rust-systems-lab/releases/latest) for Windows, macOS or Linux, or build it with
[Rust](https://rustup.rs):

```sh
git clone https://github.com/vo1dfull/rust-systems-lab
cd rust-systems-lab
cargo run --release -p sizehound -- .
```

## Learn from it

The code is meant to be read. [This guide](sizehound/docs/learn.md) goes through it step by step, with
things to break and exercises to check yourself, and
[this one](sizehound/docs/ntfs.md) explains a real filesystem byte by byte.

## Focus Areas

- Rust Fundamentals & Ownership
- Memory Safety & Error Handling
- Data Structures & Algorithms
- Systems Programming
- Concurrency & Performance
- CLI Development

## Contributing

Contributions are welcome, including first ones. [CONTRIBUTING.md](CONTRIBUTING.md) shows how to get
started, and the [good first issues](https://github.com/vo1dfull/rust-systems-lab/labels/good%20first%20issue)
say exactly where to look.

## Learning Approach

Understand the fundamentals. Write the code. Break things. Debug them. Build something useful.

----

*Learning Rust by building, experimenting, and going deeper.*

[MIT License](LICENSE)
