//! Lets a test program on Windows run its torrent engines at a fair pace, on
//! what the computer's owner leaves free.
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
//! Off those cores the tests take the whole computer for most of a minute,
//! and the owner uses it meanwhile. So they run at idle priority: whatever
//! else wants a processor gets it first. Priority does not help a program
//! that shares a core with them, so they also stay off the first third of
//! the processors, which are performance cores on the owner's desktop.
//!
//! What this changes holds for the running test program. What it starts
//! inherits the priority and the processors.
use std::io::IsTerminal;

use windows::Win32::System::Console::FreeConsole;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessAffinityMask, IDLE_PRIORITY_CLASS,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass,
    SetProcessAffinityMask, SetProcessInformation,
};

/// The C runtime calls what is listed here before `main`, so before the test
/// harness starts the first test.
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static AT_START: extern "C" fn() = at_start;

extern "C" fn at_start() {
    yield_to_the_owner();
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

fn yield_to_the_owner() {
    let _ = unsafe { SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS) };
    let (mut ours, mut all) = (0, 0);
    if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut ours, &mut all) }.is_err() {
        return;
    }
    let mut rest = all;
    for _ in 0..all.count_ones() / 3 {
        rest &= rest - 1; // without its lowest processor
    }
    if ours & rest != 0 {
        let _ = unsafe { SetProcessAffinityMask(GetCurrentProcess(), ours & rest) };
    }
}
