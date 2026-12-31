//! Operating-system limits for the short-lived PDF subprocess. Only Linux also limits the
//! files that it can use; on Windows it has the access of the current user.
use std::process::{Child, Command};

pub(super) const MEMORY_BYTES: usize = 2 * 1024 * 1024 * 1024;
/// As long as the process may run at all: drawing and reading 500 scanned pages takes minutes.
const CPU_SECONDS: u64 = super::OVERALL.as_secs();
#[cfg(target_os = "linux")]
pub(super) struct ProcessLimit;

#[cfg(target_os = "linux")]
pub(super) fn configure(command: &mut Command) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    // Cache this before fork. Checking getppid after setting PDEATHSIG closes
    // the race where the parent dies before the signal has been installed.
    let parent = unsafe { libc::getpid() };
    command.process_group(0);
    // SAFETY: this closure executes between fork and exec. It only makes
    // async-signal-safe syscalls and constructs errno-only io::Errors; no
    // locks, allocations, logging or runtime facilities are used here.
    unsafe {
        command.pre_exec(move || {
            for (resource, soft, hard) in [
                (
                    libc::RLIMIT_AS,
                    MEMORY_BYTES as libc::rlim_t,
                    MEMORY_BYTES as libc::rlim_t,
                ),
                (libc::RLIMIT_CPU, CPU_SECONDS, CPU_SECONDS + 1),
                (libc::RLIMIT_CORE, 0, 0),
                (libc::RLIMIT_FSIZE, 128 * 1024 * 1024, 128 * 1024 * 1024),
            ] {
                let limit = libc::rlimit {
                    rlim_cur: soft,
                    rlim_max: hard,
                };
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if libc::prctl(
                libc::PR_SET_NO_NEW_PRIVS,
                1 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGKILL as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
            }
            // The direct syscall avoids requiring a new glibc symbol in the
            // AppImage. CLOEXEC needs Linux >=5.11 (Ubuntu22.04 uses >=5.15).
            // Fail closed on older kernels. Do not close immediately: Rust's
            // private exec-error pipe must remain open until exec succeeds.
            if libc::syscall(
                libc::SYS_close_range,
                3 as libc::c_uint,
                libc::c_uint::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

/// Locks the PDF process in before it gets the PDF: from here on it reads nothing but `/usr`
/// and the bundled fonts, changes no file, opens no connection and starts no program.
#[cfg(target_os = "linux")]
pub(super) fn lock(fonts: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    lock_files(fonts)?;
    #[cfg(target_arch = "x86_64")]
    lock_calls()?;
    Ok(())
}

/// The version of Landlock, which came with Linux 5.13. None where a system has it not or has
/// it switched off.
#[cfg(target_os = "linux")]
fn landlock() -> Option<i64> {
    const VERSION: libc::c_uint = 1;
    let none = std::ptr::null::<u64>();
    // SAFETY: the kernel only answers with its version here.
    let version =
        unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, none, 0usize, VERSION) };
    (version > 0).then_some(version)
}

/// PDFs have to work without Landlock too, so then the other limits are all.
#[cfg(target_os = "linux")]
fn lock_files(fonts: Option<std::path::PathBuf>) -> anyhow::Result<()> {
    use std::os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    };
    #[repr(C, packed)]
    struct PathBeneath {
        allowed: u64,
        parent: i32,
    }
    const PATH_BENEATH: libc::c_int = 1;
    const READ: u64 = 1 << 2 | 1 << 3;
    let error = |what: &str| anyhow::anyhow!("{what}: {}", std::io::Error::last_os_error());
    let Some(version) = landlock() else {
        return Ok(());
    };
    // How many kinds of access this version knows. Everything that is not allowed is refused.
    let kinds = match version {
        1 => 13,
        2 => 14,
        3 | 4 => 15,
        _ => 16,
    };
    let refused: u64 = (1 << kinds) - 1;
    // SAFETY: the pointers are valid for the given sizes, and the descriptor is new.
    let rules = unsafe {
        let rules = libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &refused,
            size_of_val(&refused),
            0 as libc::c_uint,
        );
        anyhow::ensure!(rules >= 0, error("Cannot limit the PDF process"));
        OwnedFd::from_raw_fd(rules as i32)
    };
    for folder in fonts.into_iter().chain(["/usr".into()]) {
        let mut options = std::fs::OpenOptions::new();
        let Ok(folder) = options.read(true).custom_flags(libc::O_PATH).open(folder) else {
            continue;
        };
        let rule = PathBeneath {
            allowed: READ,
            parent: folder.as_raw_fd(),
        };
        // SAFETY: both descriptors are open and the rule has the layout of the kernel.
        let added = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                rules.as_raw_fd(),
                PATH_BENEATH,
                &rule,
                0 as libc::c_uint,
            )
        };
        anyhow::ensure!(added == 0, error("Cannot allow the fonts"));
    }
    // SAFETY: the descriptor is open; the process has PR_SET_NO_NEW_PRIVS.
    let locked = unsafe {
        libc::syscall(
            libc::SYS_landlock_restrict_self,
            rules.as_raw_fd(),
            0 as libc::c_uint,
        )
    };
    anyhow::ensure!(locked == 0, error("Cannot lock the PDF process"));
    Ok(())
}

/// Refuses the calls that lead around the rules for files: other programs of the user do
/// what they are asked for over a socket, the session bus even starts programs.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn lock_calls() -> anyhow::Result<()> {
    use libc::{BPF_ABS, BPF_JEQ, BPF_JGE, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W};
    const X86_64: u32 = 0xc000_003e;
    // Calls with this bit are the same ones for programs with 32-bit pointers.
    const X32: u32 = 0x4000_0000;
    let refused = [
        libc::SYS_socket,
        libc::SYS_io_uring_setup,
        libc::SYS_execve,
        libc::SYS_execveat,
    ];
    let load = |at: usize| unsafe { libc::BPF_STMT((BPF_LD | BPF_W | BPF_ABS) as u16, at as u32) };
    let answer = |value: u32| unsafe { libc::BPF_STMT((BPF_RET | BPF_K) as u16, value) };
    // Jumps over the number of steps after a yes and after a no.
    let when = |test: u32, value: u32, yes: u8, no: u8| unsafe {
        libc::BPF_JUMP((BPF_JMP | test | BPF_K) as u16, value, yes, no)
    };
    let refuse = answer(libc::SECCOMP_RET_ERRNO | libc::EPERM as u32);
    let mut filter = vec![
        load(std::mem::offset_of!(libc::seccomp_data, arch)),
        when(BPF_JEQ, X86_64, 1, 0),
        refuse,
        load(std::mem::offset_of!(libc::seccomp_data, nr)),
        when(BPF_JGE, X32, 0, 1),
        refuse,
    ];
    for call in refused {
        filter.extend([when(BPF_JEQ, call as u32, 0, 1), refuse]);
    }
    filter.push(answer(libc::SECCOMP_RET_ALLOW));
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_mut_ptr(),
    };
    // SAFETY: the program and its filter live until the call has copied them.
    let locked = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER as libc::c_ulong,
            &program,
        )
    };
    anyhow::ensure!(
        locked == 0,
        "Cannot lock the PDF process: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn attach(_: &Child) -> anyhow::Result<ProcessLimit> {
    Ok(ProcessLimit)
}

#[cfg(windows)]
pub(super) struct ProcessLimit {
    // OwnedHandle closes the last, non-inheritable handle on drop; the job's
    // KILL_ON_JOB_CLOSE flag then terminates any still-running worker.
    _job: std::os::windows::io::OwnedHandle,
}

#[cfg(windows)]
pub(super) fn configure(command: &mut Command) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    command.creation_flags(CREATE_NO_WINDOW);
    Ok(())
}

#[cfg(windows)]
pub(super) fn attach(child: &Child) -> anyhow::Result<ProcessLimit> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    anyhow::ensure!(
        !raw.is_null(),
        "Cannot create PDF worker job: {}",
        std::io::Error::last_os_error()
    );
    // SAFETY: CreateJobObjectW returned a new valid owned handle. Null security
    // attributes make it non-inheritable. This handle is never duplicated.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_PROCESS_TIME
        | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    // Windows job CPU time is user-mode time in 100-nanosecond units.
    limits.BasicLimitInformation.PerProcessUserTimeLimit = CPU_SECONDS as i64 * 10_000_000;
    limits.ProcessMemoryLimit = MEMORY_BYTES;
    // SAFETY: the live job handle and correctly sized limits buffer remain
    // valid throughout the call. The child has not received a PDF yet.
    anyhow::ensure!(
        unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        } != 0,
        "Cannot set PDF worker job limits: {}",
        std::io::Error::last_os_error()
    );
    // Verify enforcement was accepted before assigning the worker or letting
    // the parent send document data. Compatibility layers may report success
    // while silently ignoring individual job limits.
    let mut observed = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    anyhow::ensure!(
        unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&mut observed as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&observed) as u32,
                std::ptr::null_mut(),
            )
        } != 0,
        "Cannot verify PDF worker job limits: {}",
        std::io::Error::last_os_error()
    );
    anyhow::ensure!(
        observed.ProcessMemoryLimit == MEMORY_BYTES
            && observed.BasicLimitInformation.ActiveProcessLimit == 1
            && observed.BasicLimitInformation.PerProcessUserTimeLimit
                == CPU_SECONDS as i64 * 10_000_000
            && observed.BasicLimitInformation.LimitFlags & limits.BasicLimitInformation.LimitFlags
                == limits.BasicLimitInformation.LimitFlags,
        "Windows did not retain the required PDF worker job limits"
    );
    // SAFETY: both handles are live; the caller keeps the child waiting for
    // its stdin handshake until this assignment succeeds. Failure is fatal.
    anyhow::ensure!(
        unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } != 0,
        "Cannot assign PDF worker to restricted job: {}",
        std::io::Error::last_os_error()
    );
    Ok(ProcessLimit { _job: job })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_child_observes_resource_limits_and_no_inherited_descriptor() {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let file = std::fs::File::open("/dev/null").unwrap();
        // Deliberately create a descriptor without CLOEXEC, as a hostile native
        // dependency could do in the GUI parent.
        let descriptor = unsafe { libc::dup(file.as_raw_fd()) };
        assert!(descriptor >= 3);
        let descriptor = unsafe { OwnedFd::from_raw_fd(descriptor) };
        let folder = tempfile::tempdir().unwrap();
        let name = concat!(module_path!(), "::linux_probe_child");
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", name.split_once("::").unwrap().1, "--nocapture"])
            .env("OPEN_TRANSLATE_LIMITS_TEST_CHILD", "1")
            .env("OPEN_TRANSLATE_LIMITS_TEST_FOLDER", folder.path())
            .env(
                "OPEN_TRANSLATE_LIMITS_TEST_FD",
                descriptor.as_raw_fd().to_string(),
            );
        configure(&mut command).unwrap();
        // libtest creates a new test thread after exec. PDEATHSIG belongs to
        // the original child thread, so inspect it here instead of querying
        // the newly created libtest thread (which correctly starts at zero).
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                let mut signal: libc::c_int = 0;
                if libc::prctl(libc::PR_GET_PDEATHSIG, &mut signal) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if signal != libc::SIGKILL {
                    return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
                }
                Ok(())
            });
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_probe_child() {
        if std::env::var_os("OPEN_TRANSLATE_LIMITS_TEST_CHILD").is_none() {
            return;
        }
        for (resource, soft, hard) in [
            (libc::RLIMIT_AS, 2_147_483_648, 2_147_483_648),
            (libc::RLIMIT_CPU, CPU_SECONDS, CPU_SECONDS + 1),
            (libc::RLIMIT_CORE, 0, 0),
            (libc::RLIMIT_FSIZE, 134_217_728, 134_217_728),
        ] {
            let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
            assert_eq!(unsafe { libc::getrlimit(resource, &mut limit) }, 0);
            assert_eq!(
                (limit.rlim_cur, limit.rlim_max),
                (soft, hard),
                "resource {resource}"
            );
        }
        assert_eq!(
            unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) },
            1
        );
        assert_eq!(unsafe { libc::getpgrp() }, unsafe { libc::getpid() });
        let descriptor: i32 = std::env::var("OPEN_TRANSLATE_LIMITS_TEST_FD")
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(unsafe { libc::fcntl(descriptor, libc::F_GETFD) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EBADF)
        );
        let folder = std::env::var_os("OPEN_TRANSLATE_LIMITS_TEST_FOLDER").unwrap();
        let folder = std::path::PathBuf::from(folder);
        let own = folder.join("own");
        std::fs::write(&own, "text").unwrap();
        lock(None).unwrap();
        assert!(std::fs::read_dir("/usr/lib").unwrap().next().is_some());
        let refused = |result: std::io::Result<()>, what: &str| {
            let kind = result.map_err(|error| error.kind());
            assert_eq!(kind, Err(std::io::ErrorKind::PermissionDenied), "{what}");
        };
        if landlock().is_some() {
            refused(std::fs::read(&own).map(drop), "read a file");
            refused(std::fs::write(&own, "other"), "change a file");
            refused(std::fs::write(folder.join("new"), ""), "write a file");
            refused(std::fs::remove_file(&own), "delete a file");
            refused(std::fs::read_dir("/etc").map(drop), "list a folder");
        }
        #[cfg(target_arch = "x86_64")]
        {
            refused(
                std::net::UdpSocket::bind("127.0.0.1:0").map(drop),
                "network",
            );
            let bus = std::os::unix::net::UnixStream::connect(folder.join("bus"));
            refused(bus.map(drop), "socket");
            refused(Command::new("/bin/true").status().map(drop), "program");
            // The same call by its number for programs with 32-bit pointers.
            let x32 = unsafe { libc::syscall(0x4000_0000 | libc::SYS_socket, libc::AF_UNIX, 1, 0) };
            assert_eq!(x32, -1);
            let error = std::io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(libc::EPERM));
        }
    }
    #[cfg(windows)]
    #[test]
    fn windows_job_limits_are_assigned_and_drop_terminates_worker() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
            System::{JobObjects::*, Threading::WaitForSingleObject},
        };
        let directory = tempfile::tempdir().unwrap();
        let ready = directory.path().join("ready");
        let name = concat!(module_path!(), "::windows_waiting_child");
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", name.split_once("::").unwrap().1])
            .env("OPEN_TRANSLATE_LIMITS_TEST_CHILD", "1")
            .env("OPEN_TRANSLATE_LIMITS_TEST_READY", &ready)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        configure(&mut command).unwrap();
        let mut child = command.spawn().unwrap();
        let limit = attach(&child).unwrap();
        let mut observed = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        assert_ne!(
            unsafe {
                QueryInformationJobObject(
                    limit._job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&mut observed as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of_val(&observed) as u32,
                    std::ptr::null_mut(),
                )
            },
            0
        );
        assert_eq!(observed.ProcessMemoryLimit, 2_147_483_648);
        assert_eq!(observed.BasicLimitInformation.ActiveProcessLimit, 1);
        assert_eq!(
            observed.BasicLimitInformation.PerProcessUserTimeLimit,
            CPU_SECONDS as i64 * 10_000_000
        );
        assert_eq!(
            observed.BasicLimitInformation.LimitFlags,
            JOB_OBJECT_LIMIT_PROCESS_MEMORY
                | JOB_OBJECT_LIMIT_PROCESS_TIME
                | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        );
        let mut in_job = 0;
        assert_ne!(
            unsafe {
                IsProcessInJob(
                    child.as_raw_handle(),
                    limit._job.as_raw_handle(),
                    &mut in_job,
                )
            },
            0
        );
        assert_ne!(in_job, 0);
        // Prove the helper entered its stdin wait, rather than merely relying
        // on a test-harness process that could have already exited normally.
        let started = std::time::Instant::now();
        while !ready.exists() && started.elapsed() < std::time::Duration::from_secs(5) {
            assert_eq!(
                unsafe { WaitForSingleObject(child.as_raw_handle(), 0) },
                WAIT_TIMEOUT
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(ready.exists(), "Windows worker helper did not become ready");
        assert_eq!(
            unsafe { WaitForSingleObject(child.as_raw_handle(), 0) },
            WAIT_TIMEOUT
        );
        drop(limit);
        assert_eq!(
            unsafe { WaitForSingleObject(child.as_raw_handle(), 5_000) },
            WAIT_OBJECT_0
        );
        // KILL_ON_JOB_CLOSE promises termination, not a nonzero exit code.
        // The pipe remains open, so this blocked helper cannot finish itself.
        child.wait().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_waiting_child() {
        if std::env::var_os("OPEN_TRANSLATE_LIMITS_TEST_CHILD").is_none() {
            return;
        }
        use std::io::Read;
        std::fs::write(
            std::env::var_os("OPEN_TRANSLATE_LIMITS_TEST_READY").unwrap(),
            b"ready",
        )
        .unwrap();
        let mut byte = [0];
        std::io::stdin().read_exact(&mut byte).unwrap();
    }
}
