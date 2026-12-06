//! Entry point. Everything interesting is in the library next door.

use std::process::ExitCode;

fn main() -> ExitCode {
    sizehound::run()
}
