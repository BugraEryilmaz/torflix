//! Lets a test program on Windows run its torrent engines at a fair pace.
//!
//! Many tests here and in `torflix-desktop`, which includes this file too,
//! start real torrent engines and judge them in seconds. Windows keeps a
//! program without a window on the efficiency cores of a processor that has
//! them, with every build on the computer, while the performance cores
//! sleep. Beside a build the tests failed there for two reasons that say
//! nothing about Torflix:
//!
//! - They shared those few cores with it.
//! - In a program with a console, each thread that starts first asks the
//!   console's own process, one at a time, and that waits for the same cores:
//!   3 to 10 ms a thread instead of 0.06. The engines of the first tests
//!   start 2500 threads.
//!
//! What this changes holds for the running test program only.
use std::io::IsTerminal;

use windows::Win32::System::Console::FreeConsole;
use windows::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetProcessInformation,
};

/// The C runtime calls what is listed here before `main`, so before the test
/// harness starts the first test.
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static AT_START: extern "C" fn() = at_start;

extern "C" fn at_start() {
    // Execution speed is ours to say, and it is not to be throttled.
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // The struct is the one this class takes, with its size. A Windows that
    // does not know it says no, and the tests run as they did.
    let _ = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of_val(&state) as u32,
        )
    };
    // Output that goes to a pipe or a file, as in CI, needs no console.
    if !std::io::stdout().is_terminal() && !std::io::stderr().is_terminal() {
        let _ = unsafe { FreeConsole() };
    }
}
