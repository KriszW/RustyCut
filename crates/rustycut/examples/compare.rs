//! Compares the library with its port to Blood, see `rustycut::compare`.

#[cfg(feature = "compare-mimalloc")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    rustycut::compare::main();
}
