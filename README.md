# 🛖 hut

<p align="center">
  <strong>A fast build system and package manager for C/C++</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/version-0.4.0-blue" alt="Version">
  <img src="https://img.shields.io/badge/language-Rust-red" alt="Language">
  <img src="https://img.shields.io/badge/C%2FC%2B%2B-supported-blueviolet" alt="C/C++">
</p>

```
    __          __ 
   / /_  __  __/ /_
  / __ \/ / / / __/
 / / / / /_/ / /_  
/_/ /_/\__,_/\__/  
```

hut is a **fast, all-in-one build system and package manager** for C and C++ projects. It replaces cmake + make + vcpkg + conan with a single, zero-config tool.

---

## ✨ Features

- ⚡ **Zero-config builds** — drop a `hut.toml` and go
- 📦 **Package manager built-in** — no external package manager needed
- 🔒 **Deterministic lockfiles** — reproducible builds with `hut.lock`
- 🔖 **Semver resolution** — `^1.0`, `>=2.0,<3.0`, `=1.2.3` matched against git tags
- 🔥 **Hot rebuilds** — only rebuilds changed files
- 👀 **Watch mode** — `hut dev` rebuilds on file changes
- 🌐 **Package index** — search and install from 160+ curated packages (`hut search`)
- 🔗 **Workspaces** — run commands across multiple packages
- 🎨 **Templates** — scaffold projects with `hut create`
- 📊 **Info & tree** — inspect your dependency graph
- 🪡 **Include system** — header-only library handling
- 🔄 **Self-update** — easy upgrades
- 🐚 **Shell completions** — bash, zsh, fish support

---

## 📋 Commands

| Command | Description |
|---------|-------------|
| `hut init [name]` | Create a new hut project |
| `hut create <template>` | Scaffold from template (`lib`, `app`, `raylib-game`) |
| `hut build [--release]` | Compile the project |
| `hut run [target]` | Build and run a target |
| `hut test` | Discover and run test targets |
| `hut dev` | Watch for changes and rebuild |
| `hut install` | Install all dependencies |
| `hut add <pkg>` | Add a dependency |
| `hut remove <pkg>` | Remove a dependency |
| `hut update [pkg]` | Update dependencies |
| `hut outdated` | List outdated dependencies |
| `hut link [path]` | Symlink a local package for development |
| `hut unlink <pkg>` | Remove a local dev symlink |
| `hut publish` | Show publishing instructions |
| `hut patch <pkg>` | Extract a dependency's source for local patching |
| `hut info` | Show project info and dependency tree |
| `hut upgrade` | Self-update hut to the latest version |
| `hut workspace add/ls/run` | Manage workspace members |
| `hut pm cache/ls/bin` | Manage the package cache |
| `hut completions <shell>` | Generate shell completions |
| `hut search <query>` | Search the package registry |

---

## 🚀 Quick Start

```bash
# Create a new project
$ hut init my-app
  Created hut.toml
  Created src/main.c (hello world)

  Next steps:
    hut build

$ cd my-app

# Build it
$ hut build
  Compiling src/main.c
  Linking target/debug/my-app
  Done in 0.12s

# Run it
$ hut run
  Hello from my-app!

# Search for a package and add it
$ hut search cJSON
$ hut add cJSON

# Watch and rebuild
$ hut dev
  Watching for changes...
```

---

## 📦 hut.toml

Run `hut init` to create a manifest and a starter program. This example
builds the C files directly under `src` and adds two header search paths.

```toml
[package]
name = "my-app"
version = "0.1.0"

[build]
kind = "executable"
sources = ["src/*.c"]
opt-level = 2
include-dirs = ["include", "vendor/headers"]

[dependencies]
cJSON = "^1.7"

[dev-dependencies]
acutest = "latest"
```

Hut accepts file paths, directories and globs. Without a source list it
searches `src/` recursively, then checks the project root for loose files.
Compiler flags, included headers, and the set of linked objects affect
whether Hut can reuse a previous build.

### Libraries and named executables

Run `hut create lib` in an empty directory and then `hut build` to produce
`target/debug/libmylib.a`. For a single library, set `kind = "staticlib"`
or `kind = "sharedlib"` under `[build]`. Use GCC or Clang for shared libraries.

Declare targets explicitly when a project has multiple entry points.
`hut build` builds the declared libraries and executables. Use
`hut run inspect` to select an executable by name.

```toml
[[libraries]]
name = "core"
lib_type = "static"
sources = ["src/core.c"]

[[executables]]
name = "inspect"
sources = ["tools/inspect.c", "src/core.c"]

[[executables]]
name = "convert"
sources = ["tools/convert.c", "src/core.c"]
```

### Tests and CI

Run `hut test` to build and execute tests. By default, each C or C++ file
under `tests/` supplies a test entry point. Hut includes project sources
that do not define `main`. For a test with several files, list every source
in a `[[tests]]` block. Explicit test targets replace discovery.

```toml
[[tests]]
name = "core"
sources = ["tests/core.c", "tests/support.c", "src/core.c"]
```

Test compilation errors and nonzero test exits fail the command.
`hut lint` and `hut workspace run` also return a nonzero exit status
when a tool or workspace member fails.

### Dependencies and local development

Run `hut install` and commit `hut.lock` with the project. Version 2 lockfiles
record the Git commit and source checksum for remote dependencies. An install
with an older lockfile resolves its saved versions and writes the new format.
Hut rejects invalid constraints and errors if no tag satisfies a requested
version. Use `hut outdated` to check compatible releases and `hut update cJSON`
to refresh a pin.

Use `hut link ../mylib` to register a local package, then `hut add mylib` in
the consuming project. Local links follow edits to the working directory.
Run `hut unlink mylib` to remove the override. A package that only exists
locally must be linked on each machine that builds the project.

---

## 🆚 Comparison

| Feature | hut | CMake | Make | vcpkg | Conan |
|---------|-----|-------|------|-------|-------|
| **Zero-config** | ✅ | ❌ | ❌ | ❌ | ❌ |
| **Package manager** | ✅ Built-in | ❌ | ❌ | ✅ (separate) | ✅ (separate) |
| **Lockfile** | ✅ `hut.lock` | ❌ | ❌ | ❌ | ✅ |
| **Watch mode** | ✅ `hut dev` | ❌ | ❌ | ❌ | ❌ |
| **Single binary** | ✅ ~11MB | ❌ | ❌ | ❌ | ❌ |
| **Templates** | ✅ | ❌ | ❌ | ❌ | ❌ |
| **Shell completions** | ✅ | ❌ | ❌ | ❌ | ❌ |
| **C/C++ support** | ✅ | ✅ | ✅ | ✅ | ✅ |
| **IDE integration** | 🔜 | ✅ | ✅ | ✅ | ✅ |

---

## 📐 Architecture

```
┌─────────────────────────────────────────────────────────────┐
│                         hut CLI                             │
│                    (clap derive parser)                     │
├─────────────────────────────────────────────────────────────┤
│  Commands                                                   │
│  ┌──────────┬──────────┬──────────┬──────────┬──────────┐   │
│  │  init    │  create  │  build   │  run     │  test    │   │
│  ├──────────┼──────────┼──────────┼──────────┼──────────┤   │
│  │  add     │  remove  │  install │  update  │ outdated │   │
│  ├──────────┼──────────┼──────────┼──────────┼──────────┤   │
│  │  link    │  publish │  search  │  info    │          │   │
│  ├──────────┼──────────┼──────────┼──────────┼──────────┤   │
│  │  dev     │  patch   │  pm      │  upgrade │ complet. │   │
│  └──────────┴──────────┴──────────┴──────────┴──────────┘   │
├─────────────────────────────────────────────────────────────┤
│  Core Library (libhut)                                      │
│  ┌──────────┬──────────┬──────────┬──────────┬──────────┐   │
│  │ config   │ resolver │ fetcher  │ builder  │ registry │   │
│  ├──────────┼──────────┼──────────┼──────────┼──────────┤   │
│  │ lockfile │ package  │ include  │  error   │          │   │
│  └──────────┴──────────┴──────────┴──────────┴──────────┘   │
├─────────────────────────────────────────────────────────────┤
│  External                                                   │
│  ┌──────────┬──────────┬──────────┬───────────┐             │
│  │  gcc/    │  git     │  HTTP    │  tar.gz   │             │
│  │  clang   │  repos   │  registry│  archives │             │
│  └──────────┴──────────┴──────────┴───────────┘             │
└─────────────────────────────────────────────────────────────┘
```

---

## 🔧 Installation

### From Source

```bash
git clone https://github.com/oliynykmax/hut.git ~/.hut
cd ~/.hut
cargo build --release
cp target/release/hut ~/.local/bin/
```

### Via Script

```bash
curl -fsSL https://raw.githubusercontent.com/oliynykmax/hut/main/install.sh | bash
```

### Dependencies

hut needs a C/C++ compiler toolchain on your system:

| Dependency | Why | Install |
|---|---|---|
| **gcc**, **clang**, or **ftlc** | Compiles C/C++ projects | `apt install gcc`, `apt install clang`, or [install Rysana FTLC](https://github.com/rysana-os/ftlc) |
| **g++** or **clang++** | Compiles C++ projects with GCC or Clang | `apt install g++` or comes with clang |
| **git** | Fetches git-based package dependencies | `apt install git` |
| **libtcc** | JIT compilation via `hut run --jit` (optional) | `apt install tcc libtcc-dev` |
| **Rust** | Builds hut itself from source | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh` |

### Choose a compiler

Put `ftlc` on your `PATH` and run `hut build --compiler ftlc` to save the selection.
You can also set `compiler = "ftlc"` under `[build]` in `hut.toml`.
Hut uses `ftlc` to compile C and C++ and to link the executable.
FTLC 0.5.5 links static executables and requires objects and archives built
with FTLC. Hut rebuilds source dependencies and caches their archives by
compiler. Custom package recipes receive `CC` and `CXX`. Recipes that hardcode
another compiler must use these variables or provide compatible artifacts.

An explicit compiler choice takes precedence over `CC` and `CXX`. Hut saves
a command-line selection after a successful build. With `compiler = "auto"`,
Hut uses available environment overrides and otherwise tries `gcc`, `clang`,
`ftlc`, then `cc`. Interactive `hut init` and `hut build --compiler auto`
let you choose an installed compiler.

---

## 📂 Project Structure

```
my-project/
├── hut.toml          # Project config
├── hut.lock          # Dependency lockfile (auto-generated)
├── src/
│   ├── main.c        # Entry point
│   ├── lib.c         # Library code
│   └── utils.c       # Utilities
├── include/
│   └── mylib.h       # Public headers
├── tests/
│   └── test_main.c   # Test file
└── target/           # Build output (gitignored)
    ├── debug/
    │   └── my-project
    └── release/
        └── my-project
```

---

## 🧪 Include System

hut has a smart include system that automatically manages header-only libraries:

```toml
[build]
kind = "executable"
sources = ["src/*.c"]
include-dirs = ["include", "vendor/stb"]
```

This ensures header-only libraries are tracked for rebuilds and properly included in the build graph.

---

## ⚡ Performance

*Benchmarks run on: Linux x86_64, AMD EPYC 7C13 (16 threads), GCC 13.3.0, hut 0.1.0 (release). 100 C files.*

### Cold Build (from scratch)

| Tool | Time | Notes |
|------|------|-------|
| hut | **0.694s** | Rayon-parallel across 16 threads |
| `make -j16` | **0.707s** | GNU Make with full parallelism |
| `gcc *.c -o app` | **1.668s** | Single-process baseline |

hut uses rayon for true parallel compilation — matching and beating `make -j16` on cold builds.

### Hot Build (no changes, `.o` caching)

| Tool | Time |
|------|------|
| `make -j16` | **0.005s** |
| hut | **0.007s** |

hut uses `.o` timestamp caching — only changed files are recompiled. Within 2ms of `make` on hot builds. Effectively tied.

### Runtime Performance — fib(45)

| Compiler | Time | Notes |
|----------|------|-------|
| hut (`--release`, `-O2`) | 2.434s | Identical generated code |
| gcc `-O2` | 2.428s | Baseline |

Both produce identical machine code — hut adds zero runtime overhead.

> *Run `./benchmarks/bench.sh` to generate fresh numbers on your system.*

---

## 🗺️ Roadmap

- [ ] IDE integration (compile_commands.json, LSP)
- [ ] Cross-compilation targets
- [ ] Pre-compiled headers (PCH) support
- [ ] Distributed build caching
- [ ] Plugin system
- [ ] Official package registry
- [ ] WebAssembly targets
- [ ] CUDA/OpenCL support

---

## 🤝 Contributing

Contributions are welcome! Check the [GitHub repository](https://github.com/oliynykmax/hut) for issues and pull requests.

```bash
git clone git@github.com:oliynykmax/hut.git
cd hut
cargo build
cargo test
```

---

<p align="center">
  <sub>Built with Rust. Simple and fast.</sub>
</p>
