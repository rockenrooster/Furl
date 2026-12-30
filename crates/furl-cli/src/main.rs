//! furl.exe, and furl for Linux. All that it does stands in lib.rs, which `furl-no-avx2` has inside as well.
furl_engine::checks_processor!(furl_engine::base::processor::TOOL);

fn main() {
    furl_cli::main();
}
