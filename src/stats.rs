//! CPU and memory use of the PC.

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::Result;

/// In percent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stats {
    pub cpu: u32,
    pub ram: u32,
}

/// CPU time of all cores since boot, in units of 100 ns.
#[derive(Clone, Copy)]
struct CpuTime {
    idle: u64,
    /// Including `idle`.
    total: u64,
}

impl CpuTime {
    fn now() -> Result<CpuTime> {
        let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
        // SAFETY: the pointers refer to locals that outlive the call.
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user))? };
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        Ok(CpuTime {
            idle: ticks(idle),
            // The kernel time includes the idle time.
            total: ticks(kernel) + ticks(user),
        })
    }

    /// Percentage of the time since `before` that was not idle.
    fn used_since(self, before: CpuTime) -> u32 {
        let total = self.total.saturating_sub(before.total);
        let idle = self.idle.saturating_sub(before.idle).min(total);
        ((total - idle) * 100 + total / 2)
            .checked_div(total)
            .unwrap_or(0) as u32
    }
}

/// Measures the CPU use between its samples.
#[derive(Default)]
pub struct Sampler {
    last: Option<CpuTime>,
}

impl Sampler {
    /// The first sample only starts the measurement.
    pub fn sample(&mut self) -> Result<Option<Stats>> {
        let now = CpuTime::now()?;
        let Some(before) = self.last.replace(now) else {
            return Ok(None);
        };
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `memory` outlives the call and states its size.
        unsafe { GlobalMemoryStatusEx(&mut memory)? };
        Ok(Some(Stats {
            cpu: now.used_since(before),
            ram: memory.dwMemoryLoad,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_use_between_two_times() {
        let time = |idle, total| CpuTime { idle, total };
        assert_eq!(time(175, 200).used_since(time(100, 100)), 25);
        assert_eq!(time(100, 200).used_since(time(100, 100)), 100);
        assert_eq!(time(200, 200).used_since(time(100, 100)), 0);
        // No time passed, or the counters disagree.
        assert_eq!(time(100, 100).used_since(time(100, 100)), 0);
        assert_eq!(time(300, 200).used_since(time(100, 100)), 0);
    }

    #[test]
    fn samples_this_pc() {
        let mut sampler = Sampler::default();
        assert_eq!(sampler.sample().unwrap(), None);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let stats = sampler.sample().unwrap().unwrap();
        assert!(stats.cpu <= 100 && (1..=100).contains(&stats.ram));
    }
}
