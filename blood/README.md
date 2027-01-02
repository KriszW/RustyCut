# RustyCut in Blood

A port of the computing and editing code of the RustyCut library to
[Blood](https://github.com/anomalyco/blood), made to find out which one is faster. It is an
experiment: no app uses it.

## Result

Both programs give the same results, so the times can be compared. Which one is faster depends on
the memory allocator of the Rust program:

| compared with Blood | calculations | editing | all together |
|---|---|---|---|
| Rust as shipped (allocator of Windows) | 1.21 | 1.04 | 1.09 |
| Rust with the allocator `mimalloc` | 1.09 | 0.70 | 0.80 |

The numbers are the time of Rust divided by the time of Blood (geometric mean), so above 1 Blood is
faster and below 1 Rust is faster. Two more runs gave 1.12 and 1.13 for Rust as shipped.

In words: Blood is about 10 % ahead of the Rust library as it is today. With another allocator,
which is one more dependency and two lines, Rust is about 25 % ahead. The code of the library is the same in
both cases.

<details>
<summary>All times</summary>

| work | rust | rust-mimalloc | blood | rust / blood | rust-mimalloc / blood | spread |
|---|---|---|---|---|---|---|
| colour a picture | 117 ms | 111 ms | 66.2 ms | 1.76 | 1.68 | 12% |
| read a colour table | 6.54 ms | 4.82 ms | 4.44 ms | 1.47 | 1.09 | 68% |
| use a colour table | 65.2 ms | 58.8 ms | 88.8 ms | 0.73 | 0.66 | 28% |
| write a colour table | 11.1 ms | 9.18 ms | 2.46 ms | 4.51 | 3.73 | 51% |
| make the HDR table | 32.1 ms | 27.5 ms | 22 ms | 1.46 | 1.25 | 24% |
| draw four scopes | 113 ms | 105 ms | 204 ms | 0.55 | 0.51 | 23% |
| stretch a minute of sound | 184 ms | 164 ms | 159 ms | 1.16 | 1.03 | 32% |
| listen to two recordings | 81.4 ms | 71.4 ms | 106 ms | 0.77 | 0.68 | 55% |
| find the offset | 303 ms | 272 ms | 372 ms | 0.81 | 0.73 | 22% |
| find beats | 14.9 ms | 15.1 ms | 15.7 ms | 0.95 | 0.97 | 3% |
| find speech and captions | 5.18 ms | 4.61 ms | 2.11 ms | 2.46 | 2.19 | 60% |
| follow an object | 226 ms | 230 ms | 260 ms | 0.87 | 0.89 | 11% |
| rotate and undo, 100 clips | 1.64 µs | 1.11 µs | 1.16 µs | 1.42 | 0.96 | 59% |
| split and undo, 100 clips | 2.22 µs | 1.47 µs | 2.39 µs | 0.93 | 0.61 | 50% |
| find a free place, 100 clips | 121 ns | 116 ns | 139 ns | 0.87 | 0.83 | 44% |
| close a gap and undo, 100 clips | 41.8 µs | 26.7 µs | 44.6 µs | 0.94 | 0.60 | 49% |
| layers of a frame, 100 clips | 366 ns | 209 ns | 160 ns | 2.30 | 1.31 | 74% |
| copy a project, 100 clips | 60 µs | 11.4 µs | 46.9 µs | 1.28 | 0.24 | 35% |
| write a project, 100 clips | 165 µs | 130 µs | 101 µs | 1.63 | 1.29 | 56% |
| read a project, 100 clips | 354 µs | 295 µs | 688 µs | 0.51 | 0.43 | 36% |
| check a project, 100 clips | 47 µs | 35.4 µs | 48.6 µs | 0.97 | 0.73 | 46% |
| rotate and undo, 1000 clips | 5.3 µs | 5.54 µs | 5.16 µs | 1.03 | 1.07 | 59% |
| split and undo, 1000 clips | 8.16 µs | 7.82 µs | 17.9 µs | 0.46 | 0.44 | 32% |
| find a free place, 1000 clips | 1.14 µs | 1.15 µs | 1.46 µs | 0.78 | 0.79 | 62% |
| close a gap and undo, 1000 clips | 1.75 ms | 1.13 ms | 2 ms | 0.87 | 0.57 | 34% |
| layers of a frame, 1000 clips | 1.56 µs | 1.34 µs | 1.36 µs | 1.15 | 0.99 | 48% |
| copy a project, 1000 clips | 442 µs | 148 µs | 252 µs | 1.75 | 0.59 | 43% |
| write a project, 1000 clips | 1.48 ms | 1.26 ms | 991 µs | 1.49 | 1.27 | 58% |
| read a project, 1000 clips | 3.42 ms | 2.7 ms | 6.43 ms | 0.53 | 0.42 | 32% |
| check a project, 1000 clips | 522 µs | 308 µs | 468 µs | 1.12 | 0.66 | 48% |
| rotate and undo, 10000 clips | 89.3 µs | 40.7 µs | 44.1 µs | 2.02 | 0.92 | 54% |
| split and undo, 10000 clips | 190 µs | 194 µs | 176 µs | 1.08 | 1.10 | 8% |
| find a free place, 10000 clips | 13.9 µs | 13.2 µs | 15.3 µs | 0.91 | 0.87 | 54% |
| close a gap and undo, 10000 clips | 168 ms | 159 ms | 200 ms | 0.84 | 0.80 | 22% |
| layers of a frame, 10000 clips | 17.3 µs | 16.8 µs | 18.3 µs | 0.94 | 0.92 | 37% |
| copy a project, 10000 clips | 4.22 ms | 944 µs | 4 ms | 1.06 | 0.24 | 51% |
| write a project, 10000 clips | 18.5 ms | 14.2 ms | 10.3 ms | 1.80 | 1.39 | 44% |
| read a project, 10000 clips | 35.4 ms | 25.3 ms | 62.6 ms | 0.56 | 0.40 | 34% |
| check a project, 10000 clips | 8.31 ms | 4.14 ms | 8.01 ms | 1.04 | 0.52 | 59% |
| all together |  |  |  | 1.09 | 0.80 |  |

"Spread" is the range in which the middle half of the rounds lies, for the program with the widest
range.

</details>

### Why

- **Editing, copying and checking projects:** mostly the allocator. Blood brings its own and keeps
  texts of up to 23 bytes, like ids, without allocating. Rust asks Windows for every small text.
  With `mimalloc`, Rust copies a project 3 to 5 times as fast as before.
- **Scopes:** rounding. `f64.round` of Blood's library has a branch that the processor cannot
  predict for picture data. Without the rounding Blood took 104 ms instead of 200 ms in a trial,
  about as long as Rust. The port keeps the normal `round`.
- **Listening and finding the offset:** the Fourier transform goes through indexes in Blood, which
  are checked, and through iterators in Rust, which need no checks.
- **Reading projects:** the JSON readers. Rust uses `serde_json`, Blood its own standard library.
- **Colouring a picture, writing colour tables and finding speech:** Blood was clearly faster in
  every run, also against Rust with `mimalloc`. Not looked into.
- **Splitting a clip with 1,000 clips:** Blood takes twice as long, with 100 and 10,000 clips it
  does not. Not explained.

### How far to trust the numbers

- Measured on one computer: Windows, Ryzen 7 5700X3D, Blood 0.0.28, 12 rounds in turns. Other
  programs used 30 to 80 % of the processor. Single times vary a lot, the ratios hardly changed
  between the runs. Differences below 10 % in a single row mean nothing.
- Blood builds for newer processors (`x86-64-v3`) and checks for integer overflow. Rust as shipped
  does neither. Rust built for the same processors gave 1.09 and 1.11 all together, with the
  overflow checks as well 1.13 and 1.16.
- Both sides use one thread.
- Colouring whole pictures is an artificial load: the app does that on the graphics card or in
  FFmpeg.
- The sizes of the programs (1.1 MB and 40 MB) and the build times cannot be compared, because the
  Rust program contains the whole library with its renderer and fonts.

## What is ported

| | files |
|---|---|
| Calculations | `look`, `lut`, `hdr`, `scopes`, `stretch`, `sync`, `analysis`, `track` |
| Editing | `model`, `command` (every command with its checks and its undo), `evaluate` (layers, keyframes, transitions, volume) |

Not ported are the renderer on the graphics card, the control of FFmpeg, drawing text and SVG,
speech recognition, face detection, the assistant and MCP, working together, the server and all
apps. Smaller helpers that only those parts need are missing too, and commands cannot be read from
JSON.

## Build and test

In this folder, with [Blood](https://github.com/anomalyco/blood) installed:

```
blood check
blood test
blood build -o ../target/compare/blood.exe
```

## Compare

From the root of the repository:

```
cargo build --release -p rustycut --features compare --example compare
```

Copy `target/release/examples/compare.exe` to `target/compare/rust.exe`. For the other allocator
build again with `--features compare-mimalloc` and copy it to `target/compare/rust-mimalloc.exe`.

```
target/compare/rust.exe inputs target/compare/inputs
target/compare/rust.exe check target/compare/inputs target/compare/rust
target/compare/blood.exe check target/compare/inputs target/compare/blood
python blood/tools/same.py target/compare/rust target/compare/blood
python blood/tools/measure.py target/compare/inputs 12 target/compare/rust.exe target/compare/rust-mimalloc.exe target/compare/blood.exe
```

`same.py` compares the results, `measure.py` runs the programs in turns and prints the table.
