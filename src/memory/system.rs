//! Darwin access is confined to this module. No elevated access for readings.
use super::{Failure, Pressure, Sample, Source};
use std::{
    ffi::CStr,
    mem::{MaybeUninit, size_of},
    path::Path,
    process::{Command, Stdio},
    ptr,
    time::Duration,
};

unsafe extern "C" {
    fn host_page_size(host: libc::host_t, size: *mut usize) -> libc::kern_return_t;
    fn mach_port_deallocate(
        task: libc::mach_port_t,
        name: libc::mach_port_t,
    ) -> libc::kern_return_t;
}

// Only called with the corresponding integer / xsw_usage kernel ABI types.
unsafe fn sysctl<T>(key: &CStr) -> Option<T> {
    let mut value = MaybeUninit::<T>::uninit();
    let mut len = size_of::<T>();
    let rc = unsafe {
        libc::sysctlbyname(
            key.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut len,
            ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len != size_of::<T>() {
        return None;
    }
    Some(unsafe { value.assume_init() })
}

pub fn physical() -> Option<u64> {
    unsafe { sysctl::<u64>(c"hw.memsize") }.filter(|n| *n > 0 && *n <= i64::MAX as u64)
}

#[allow(deprecated)]
fn pages() -> Option<(u32, u32, u32, u64)> {
    unsafe {
        let host = libc::mach_host_self();
        if host == 0 {
            return None;
        }
        let mut size = 0usize;
        let mut stats = MaybeUninit::<libc::vm_statistics64>::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        let ok = host_page_size(host, &mut size) == 0
            && size.is_power_of_two()
            && libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                stats.as_mut_ptr().cast(),
                &mut count,
            ) == 0
            && count >= libc::HOST_VM_INFO64_COUNT;
        mach_port_deallocate(libc::mach_task_self(), host);
        if !ok {
            return None;
        }
        let s = stats.assume_init();
        Some((
            s.free_count,
            s.speculative_count,
            s.compressor_page_count,
            size as u64,
        ))
    }
}

pub struct Mac(pub Option<u64>);

impl Source for Mac {
    fn sample(&self) -> Sample {
        let mut s = Sample::default();
        if let Some((free, spec, compressed, size)) = pages() {
            (s.free, s.compressed) = super::calculate(free, spec, compressed, size, self.0);
        }
        s.pressure = unsafe { sysctl::<u32>(c"kern.memorystatus_vm_pressure_level") }
            .and_then(Pressure::decode);
        s.swap = unsafe { sysctl::<libc::xsw_usage>(c"vm.swapusage") }
            .filter(|x| x.xsu_used <= x.xsu_total)
            .map(|x| x.xsu_used);
        s
    }
    fn purge(&self) -> Result<(), Failure> {
        if !Path::new("/usr/sbin/purge").is_file() {
            return Err(Failure::Missing);
        }
        // This is a fixed AppleScript Standard Additions command. The only
        // process receiving administrator rights is /usr/sbin/purge.
        let result = Command::new("/usr/bin/osascript")
            .args([
                "-e",
                r#"do shell script "/usr/sbin/purge" with administrator privileges"#,
            ])
            .stdin(Stdio::null())
            .output()
            .map_err(|_| Failure::Launch)?;
        classify(
            result.status.success(),
            &String::from_utf8_lossy(&result.stderr),
        )
    }
    fn wait(&self, duration: Duration) {
        std::thread::sleep(duration)
    }
}

pub(super) fn classify(success: bool, diagnostic: &str) -> Result<(), Failure> {
    if success {
        Ok(())
    } else if diagnostic.contains("(-128)") || diagnostic.contains("(-60006)") {
        Err(Failure::Cancelled)
    } else if [
        "(-1743)",
        "(-60005)",
        "(-60007)",
        "(-60031)",
        "(-60008)",
        "(-10004)",
        "not authorized",
        "permission denied",
        "not permitted",
        "incorrect",
        "нет прав",
        "отказано",
    ]
    .iter()
    .any(|s| diagnostic.to_lowercase().contains(s))
    {
        Err(Failure::Denied)
    } else {
        Err(Failure::Command)
    }
}
