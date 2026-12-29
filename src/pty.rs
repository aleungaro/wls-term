use std::env;
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

const MAX_FALLBACK_CLOSE_FD: libc::rlim_t = 65_536;
const DEFAULT_FALLBACK_CLOSE_FD: libc::c_int = 1024;
const MAX_PROC_SCAN_ENTRIES: usize = 2048;
const PROC_SCAN_MIN_INTERVAL: Duration = Duration::from_millis(500);

/// Manages the pseudo-terminal (PTY) master file descriptor and child shell process.
pub struct Pty {
    master: File,
    child_pid: libc::pid_t,
    home_dir: Option<String>,
    cached_pgrp_pid: Option<(libc::pid_t, libc::pid_t)>,
    last_proc_scan: Option<Instant>,
}

impl Pty {
    /// Spawns a specific program and arguments attached to a new pseudo-terminal.
    #[cfg(test)]
    pub fn spawn_program(
        program: &str,
        extra_args: &[&str],
        cols: u16,
        rows: u16,
    ) -> io::Result<(Self, OwnedFd)> {
        Self::spawn_with_options(Some(program), extra_args, None, cols, rows)
    }

    /// Spawns `program` (or `$SHELL` / `/bin/sh` when `None`) with optional arguments and
    /// initial working directory attached to a new pseudo-terminal.
    pub fn spawn_with_options(
        program: Option<&str>,
        extra_args: &[&str],
        working_dir: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> io::Result<(Self, OwnedFd)> {
        let resolved_shell;
        let program = match program {
            Some(p) => p,
            None => {
                resolved_shell = env::var("SHELL")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "/bin/sh".to_string());
                resolved_shell.as_str()
            }
        };

        // Prepare all CStrings, working directory FD, and environment arrays BEFORE fork()
        // so the child performs zero heap allocations and never mutates global `environ`.
        let prog_c = CString::new(program).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "program path contains interior NUL byte",
            )
        })?;
        let cwd_fd: Option<OwnedFd> = match working_dir {
            Some(dir) => {
                let cs = CString::new(dir).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "working directory contains interior NUL byte",
                    )
                })?;
                // SAFETY: `cs` is a valid NUL-terminated path CString. Opening with
                // `O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOCTTY` verifies directory
                // existence/type/permissions pre-fork without TOCTOU and prevents FD leaks.
                let fd = unsafe {
                    libc::open(
                        cs.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOCTTY,
                    )
                };
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: `open` succeeded and returned a newly opened owned descriptor.
                Some(unsafe { OwnedFd::from_raw_fd(fd) })
            }
            None => None,
        };
        let cwd_raw = cwd_fd.as_ref().map(AsRawFd::as_raw_fd);
        let mut arg_cstrings = Vec::with_capacity(extra_args.len());
        for arg in extra_args {
            let cs = CString::new(*arg).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "program argument contains interior NUL byte",
                )
            })?;
            arg_cstrings.push(cs);
        }
        let mut argv: Vec<*const libc::c_char> = Vec::with_capacity(2 + arg_cstrings.len());
        argv.push(prog_c.as_ptr());
        for arg in &arg_cstrings {
            argv.push(arg.as_ptr());
        }
        argv.push(ptr::null());

        let env_cstrings = build_child_env();
        let mut envp: Vec<*const libc::c_char> = Vec::with_capacity(env_cstrings.len() + 1);
        for entry in &env_cstrings {
            envp.push(entry.as_ptr());
        }
        envp.push(ptr::null());

        let winsize = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        let mut master_raw: libc::c_int = -1;
        let mut slave_raw: libc::c_int = -1;

        // SAFETY: `master_raw`, `slave_raw`, and `winsize` are valid stack pointers;
        // `name` and `termp` may be null per POSIX `openpty(3)`.
        let rc = unsafe {
            libc::openpty(
                &mut master_raw,
                &mut slave_raw,
                ptr::null_mut(),
                ptr::null_mut(),
                &winsize,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        // Enable UTF-8 backspace handling in the kernel line discipline before fork.
        // SAFETY: `slave_raw` is an open PTY slave FD returned by `openpty` above, and
        // `termios` is initialized by `tcgetattr` when it returns 0 before `assume_init`.
        unsafe {
            let mut termios = MaybeUninit::<libc::termios>::uninit();
            if libc::tcgetattr(slave_raw, termios.as_mut_ptr()) == 0 {
                let mut termios = termios.assume_init();
                termios.c_iflag |= libc::IUTF8;
                let _ = libc::tcsetattr(slave_raw, libc::TCSANOW, &termios);
            }
        }

        // Query RLIMIT_NOFILE before fork() so the fallback close loop in the child
        // stays strictly async-signal-safe and bounded if SYS_close_range is unavailable.
        // SAFETY: `rl` is a valid stack `MaybeUninit<libc::rlimit>` initialized by `getrlimit`
        // when it returns 0 before `assume_init`.
        let max_fd: libc::c_int = unsafe {
            let mut rl = MaybeUninit::<libc::rlimit>::uninit();
            if libc::getrlimit(libc::RLIMIT_NOFILE, rl.as_mut_ptr()) == 0 {
                let cur = rl.assume_init().rlim_cur;
                if cur == libc::RLIM_INFINITY {
                    MAX_FALLBACK_CLOSE_FD as libc::c_int
                } else {
                    cur.min(MAX_FALLBACK_CLOSE_FD) as libc::c_int
                }
            } else {
                DEFAULT_FALLBACK_CLOSE_FD
            }
        };

        // SAFETY: Process is single-threaded at PTY spawn time, and the child branch
        // invokes only async-signal-safe syscalls before `execvpe` / `_exit`.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let err = io::Error::last_os_error();
            // SAFETY: Both descriptors were just created by `openpty` above.
            unsafe {
                libc::close(master_raw);
                libc::close(slave_raw);
            }
            return Err(err);
        }

        if pid == 0 {
            // SAFETY: Child process executes strictly async-signal-safe POSIX/Linux calls
            // using pre-allocated `prog_c`, `cwd_raw`, `argv`, and `envp`.
            unsafe {
                // Apply pre-opened working directory FD before closing/duplicating descriptors
                // so it remains valid even if the parent had stdio FDs 0..=2 closed.
                if let Some(dir_raw) = cwd_raw {
                    if libc::fchdir(dir_raw) != 0 {
                        libc::_exit(126);
                    }
                }

                libc::close(master_raw);
                if libc::setsid() < 0 {
                    libc::_exit(126);
                }
                if libc::ioctl(slave_raw, libc::TIOCSCTTY, 0) < 0 {
                    libc::_exit(126);
                }

                for target in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
                    loop {
                        if libc::dup2(slave_raw, target) >= 0 {
                            break;
                        }
                        if *libc::__errno_location() != libc::EINTR {
                            libc::_exit(126);
                        }
                    }
                }
                if slave_raw > libc::STDERR_FILENO {
                    libc::close(slave_raw);
                }

                // Close all inherited descriptors >= 3 (Wayland socket, epoll, cwd_raw, etc.).
                let first_fd: libc::c_uint = 3;
                let flags: libc::c_uint = 0;
                if libc::syscall(
                    libc::SYS_close_range,
                    first_fd,
                    libc::c_uint::MAX,
                    flags,
                ) != 0
                {
                    let mut fd: libc::c_int = 3;
                    while fd < max_fd {
                        libc::close(fd);
                        fd += 1;
                    }
                }

                let mut empty = MaybeUninit::<libc::sigset_t>::uninit();
                if libc::sigemptyset(empty.as_mut_ptr()) == 0 {
                    let _ = libc::sigprocmask(libc::SIG_SETMASK, empty.as_ptr(), ptr::null_mut());
                }
                for sig in [
                    libc::SIGHUP,
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTERM,
                    libc::SIGUSR1,
                    libc::SIGTSTP,
                    libc::SIGTTIN,
                    libc::SIGTTOU,
                    libc::SIGCHLD,
                    libc::SIGPIPE,
                ] {
                    libc::signal(sig, libc::SIG_DFL);
                }

                libc::execvpe(prog_c.as_ptr(), argv.as_ptr(), envp.as_ptr());
                let err = *libc::__errno_location();
                let code = if err == libc::ENOENT || err == libc::ENOTDIR {
                    127
                } else {
                    126
                };
                libc::_exit(code);
            }
        }

        // SAFETY: Parent closes unused `slave_raw` and immediately wraps `master_raw` in
        // `OwnedFd` so any subsequent error path closes the master FD cleanly.
        let master_fd = unsafe {
            libc::close(slave_raw);
            OwnedFd::from_raw_fd(master_raw)
        };
        drop(cwd_fd);

        let cleanup_child = || {
            // SAFETY: `pid` is our direct child process (> 0) spawned above; `waitpid(WNOHANG)`
            // verifies it is still un-reaped before delivering `SIGHUP`.
            unsafe {
                let mut status: libc::c_int = 0;
                if libc::waitpid(pid, &mut status, libc::WNOHANG) == 0 {
                    libc::kill(pid, libc::SIGHUP);
                    let _ = libc::waitpid(pid, &mut status, libc::WNOHANG);
                }
            }
        };

        // SAFETY: `master_fd` is a valid open PTY master descriptor owned by this function.
        let fcntl_res: io::Result<()> = unsafe {
            let fd = master_fd.as_raw_fd();
            let fd_flags = libc::fcntl(fd, libc::F_GETFD);
            if fd_flags < 0 || libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) < 0 {
                Err(io::Error::last_os_error())
            } else {
                let status_flags = libc::fcntl(fd, libc::F_GETFL);
                if status_flags < 0
                    || libc::fcntl(fd, libc::F_SETFL, status_flags | libc::O_NONBLOCK) < 0
                {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            }
        };
        if let Err(err) = fcntl_res {
            cleanup_child();
            return Err(err);
        }

        let poll_fd = match master_fd.try_clone() {
            Ok(fd) => fd,
            Err(err) => {
                cleanup_child();
                return Err(err);
            }
        };
        let home_dir = env::var("HOME")
            .ok()
            .map(|h| h.trim_end_matches('/').to_string())
            .filter(|h| !h.is_empty());

        Ok((
            Self {
                master: File::from(master_fd),
                child_pid: pid,
                home_dir,
                cached_pgrp_pid: None,
                last_proc_scan: None,
            },
            poll_fd,
        ))
    }

    /// Reads available bytes from the PTY master without blocking.
    /// Returns `Ok(None)` when the shell closes the PTY (`EOF` or Linux `EIO`).
    pub fn read(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        match (&self.master).read(buf) {
            Ok(0) => Ok(None),
            Ok(n) => Ok(Some(n)),
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Writes bytes to the PTY master without blocking, retrying on `EINTR`.
    pub fn write(&self, data: &[u8]) -> io::Result<usize> {
        loop {
            match (&self.master).write(data) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                other => return other,
            }
        }
    }

    /// Notifies the kernel & child shell (`SIGWINCH`) of the new terminal grid dimensions.
    pub fn resize(&self, cols: u16, rows: u16, width_px: u16, height_px: u16) {
        let winsize = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: width_px,
            ws_ypixel: height_px,
        };
        // SAFETY: `self.master` is a valid open PTY master FD and `winsize` is initialized.
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &winsize);
        }
    }

    /// Captures the active foreground command (if any) and, when `include_cwd` is `true`,
    /// the sanitized working directory using a single `tcgetpgrp` syscall and session/pgrp-verified
    /// `/proc` reads.
    pub fn foreground_snapshot(&mut self, include_cwd: bool) -> (Option<String>, Option<String>) {
        // SAFETY: `tcgetpgrp` reads the foreground process group ID of our valid PTY master FD.
        let fg_pgrp = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };

        let (cmd, cwd_pid) = if fg_pgrp > 0 && fg_pgrp != self.child_pid {
            match read_session_comm(fg_pgrp, fg_pgrp, self.child_pid) {
                SessionComm::Found(comm) => {
                    self.cached_pgrp_pid = None;
                    (Some(comm), fg_pgrp)
                }
                SessionComm::EmptyInSession => {
                    self.cached_pgrp_pid = None;
                    (None, fg_pgrp)
                }
                SessionComm::NotFound => self.resolve_orphaned_pgrp(fg_pgrp),
            }
        } else {
            self.cached_pgrp_pid = None;
            (None, self.child_pid)
        };

        let cwd = if include_cwd {
            self.read_display_cwd(cwd_pid).or_else(|| {
                if cwd_pid != self.child_pid {
                    self.read_display_cwd(self.child_pid)
                } else {
                    None
                }
            })
        } else {
            None
        };

        (cmd, cwd)
    }

    fn resolve_orphaned_pgrp(&mut self, fg_pgrp: libc::pid_t) -> (Option<String>, libc::pid_t) {
        if let Some((cached_pgrp, cached_pid)) = self.cached_pgrp_pid {
            if cached_pgrp == fg_pgrp {
                match read_session_comm(cached_pid, fg_pgrp, self.child_pid) {
                    SessionComm::Found(comm) => return (Some(comm), cached_pid),
                    SessionComm::EmptyInSession => return (None, cached_pid),
                    SessionComm::NotFound => self.cached_pgrp_pid = None,
                }
            } else {
                self.cached_pgrp_pid = None;
            }
        }

        let now = Instant::now();
        if self
            .last_proc_scan
            .is_some_and(|last| now.saturating_duration_since(last) < PROC_SCAN_MIN_INTERVAL)
        {
            return (None, self.child_pid);
        }
        self.last_proc_scan = Some(now);

        if let Some((pid, comm)) = find_process_in_pgrp(fg_pgrp, self.child_pid) {
            self.cached_pgrp_pid = Some((fg_pgrp, pid));
            (Some(comm), pid)
        } else {
            (None, self.child_pid)
        }
    }

    /// Returns the user's cached `$HOME` directory (used for `~` shortening of `OSC 7` / `/proc` CWDs).
    pub fn home_dir(&self) -> Option<&str> {
        self.home_dir.as_deref()
    }

    /// Returns the sanitized working directory of the foreground process (or login shell),
    /// with `$HOME` shortened to `~`.
    pub fn working_directory(&mut self) -> Option<String> {
        self.foreground_snapshot(true).1
    }

    /// Returns the raw filesystem working directory of the foreground process (or login shell)
    /// from `/proc/<pid>/cwd`, suitable for spawning a same-CWD sibling terminal (`Ctrl+Shift+N`).
    pub fn raw_working_directory(&mut self) -> Option<String> {
        // SAFETY: `tcgetpgrp` reads the foreground process group ID of our valid PTY master FD.
        let fg_pgrp = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        let cwd_pid = if fg_pgrp > 0 && fg_pgrp != self.child_pid {
            match read_session_comm(fg_pgrp, fg_pgrp, self.child_pid) {
                SessionComm::Found(_) | SessionComm::EmptyInSession => fg_pgrp,
                SessionComm::NotFound => self.resolve_orphaned_pgrp(fg_pgrp).1,
            }
        } else {
            self.child_pid
        };
        read_raw_cwd(cwd_pid).or_else(|| {
            if cwd_pid != self.child_pid {
                read_raw_cwd(self.child_pid)
            } else {
                None
            }
        })
    }

    #[cfg(test)]
    pub fn foreground_command(&mut self) -> Option<String> {
        self.foreground_snapshot(false).0
    }

    /// Sends `SIGHUP` to the child's process group (`-self.child_pid`) when the child is still
    /// un-reaped, falling back to `self.child_pid` if the child has not yet formed its own pgrp.
    pub fn terminate_process_group(&self) {
        if self.child_pid <= 0 {
            return;
        }
        // SAFETY: `self.child_pid > 0` and `waitpid(WNOHANG)` checks whether our direct child is
        // still un-reaped before delivering `SIGHUP`, preventing PID-reuse races. Checking
        // `getpgid(child_pid) == child_pid` ensures we never signal our own process group if the
        // child hasn't reached `setsid()` yet.
        unsafe {
            let mut status: libc::c_int = 0;
            let waited = libc::waitpid(self.child_pid, &mut status, libc::WNOHANG);
            if waited == 0 {
                if libc::getpgid(self.child_pid) == self.child_pid {
                    if libc::kill(-self.child_pid, libc::SIGHUP) != 0 {
                        let _ = libc::kill(self.child_pid, libc::SIGHUP);
                    }
                } else {
                    let _ = libc::kill(self.child_pid, libc::SIGHUP);
                }
                let _ = libc::waitpid(self.child_pid, &mut status, libc::WNOHANG);
            }
        }
    }

    fn read_display_cwd(&self, pid: libc::pid_t) -> Option<String> {
        let mut buf = [0u8; 48];
        let proc_cwd = format_proc_path(&mut buf, pid, b"/cwd")?;
        let path = fs::read_link(proc_cwd).ok()?;
        let raw = path.to_string_lossy();
        let formatted = format_display_cwd(&raw, self.home_dir.as_deref());
        if formatted.is_empty() {
            None
        } else {
            Some(formatted)
        }
    }
}

fn read_raw_cwd(pid: libc::pid_t) -> Option<String> {
    let mut buf = [0u8; 48];
    let proc_cwd = format_proc_path(&mut buf, pid, b"/cwd")?;
    let path = fs::read_link(proc_cwd).ok()?;
    if !path.is_dir() {
        return None;
    }
    let s = path.to_str()?;
    (!s.is_empty() && !s.bytes().any(|b| b == 0)).then(|| s.to_string())
}

/// Builds the argument vector for spawning a detached same-CWD sibling `wls-term` instance.
pub(crate) fn build_sibling_args(
    exe: &Path,
    cwd: Option<&str>,
    config_path: Option<&Path>,
) -> io::Result<Vec<CString>> {
    let mut args = Vec::with_capacity(5);
    args.push(CString::new(exe.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "exe path contains NUL byte")
    })?);
    if let Some(cfg) = config_path {
        args.push(c"-c".to_owned());
        args.push(CString::new(cfg.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "config path contains NUL byte")
        })?);
    }
    if let Some(dir) = cwd.filter(|d| !d.is_empty()) {
        args.push(c"-D".to_owned());
        args.push(CString::new(dir).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "cwd contains NUL byte")
        })?);
    }
    Ok(args)
}

fn build_sibling_env() -> Vec<CString> {
    let mut vars = Vec::new();
    for (k, v) in env::vars_os() {
        if k == OsStr::new("XDG_ACTIVATION_TOKEN")
            || k == OsStr::new("DESKTOP_STARTUP_ID")
            || k == OsStr::new("WAYLAND_SOCKET")
        {
            continue;
        }
        let mut buf = Vec::with_capacity(k.len() + 1 + v.len());
        buf.extend_from_slice(k.as_bytes());
        buf.push(b'=');
        buf.extend_from_slice(v.as_bytes());
        if let Ok(cs) = CString::new(buf) {
            vars.push(cs);
        }
    }
    vars
}

/// Spawns a detached sibling `wls-term` process via double-fork so the parent immediately reaps
/// the intermediate child and never accumulates zombie processes, closing all inherited FDs >= 3
/// and stripping startup-notification tokens.
pub(crate) fn spawn_detached_sibling(
    exe: &Path,
    cwd: Option<&str>,
    config_path: Option<&Path>,
) -> io::Result<()> {
    let arg_cstrings = build_sibling_args(exe, cwd, config_path)?;
    let prog_c = arg_cstrings[0].clone();
    let mut argv: Vec<*const libc::c_char> = Vec::with_capacity(arg_cstrings.len() + 1);
    for arg in &arg_cstrings {
        argv.push(arg.as_ptr());
    }
    argv.push(ptr::null());

    let env_cstrings = build_sibling_env();
    let mut envp: Vec<*const libc::c_char> = Vec::with_capacity(env_cstrings.len() + 1);
    for entry in &env_cstrings {
        envp.push(entry.as_ptr());
    }
    envp.push(ptr::null());

    // SAFETY: Stack `MaybeUninit<libc::rlimit>` initialized by `getrlimit` when rc == 0.
    let max_fd: libc::c_int = unsafe {
        let mut rl = MaybeUninit::<libc::rlimit>::uninit();
        if libc::getrlimit(libc::RLIMIT_NOFILE, rl.as_mut_ptr()) == 0 {
            let cur = rl.assume_init().rlim_cur;
            if cur == libc::RLIM_INFINITY {
                MAX_FALLBACK_CLOSE_FD as libc::c_int
            } else {
                cur.min(MAX_FALLBACK_CLOSE_FD) as libc::c_int
            }
        } else {
            DEFAULT_FALLBACK_CLOSE_FD
        }
    };

    // SAFETY: `wls-term` is single-threaded; both intermediate child and grandchild execute
    // strictly async-signal-safe syscalls with pre-allocated `prog_c`/`argv`/`envp`.
    let mid_pid = unsafe { libc::fork() };
    if mid_pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if mid_pid == 0 {
        unsafe {
            let _ = libc::setsid();
            let grand_pid = libc::fork();
            if grand_pid != 0 {
                libc::_exit(if grand_pid < 0 { 1 } else { 0 });
            }

            let devnull = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
            if devnull >= 0 {
                for target in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
                    let _ = libc::dup2(devnull, target);
                }
                if devnull > libc::STDERR_FILENO {
                    libc::close(devnull);
                }
            }

            let first_fd: libc::c_uint = 3;
            let flags: libc::c_uint = 0;
            if libc::syscall(libc::SYS_close_range, first_fd, libc::c_uint::MAX, flags) != 0 {
                let mut fd: libc::c_int = 3;
                while fd < max_fd {
                    libc::close(fd);
                    fd += 1;
                }
            }

            let mut empty = MaybeUninit::<libc::sigset_t>::uninit();
            if libc::sigemptyset(empty.as_mut_ptr()) == 0 {
                let _ = libc::sigprocmask(libc::SIG_SETMASK, empty.as_ptr(), ptr::null_mut());
            }
            for sig in [
                libc::SIGHUP,
                libc::SIGINT,
                libc::SIGQUIT,
                libc::SIGTERM,
                libc::SIGUSR1,
                libc::SIGPIPE,
            ] {
                libc::signal(sig, libc::SIG_DFL);
            }

            libc::execve(prog_c.as_ptr(), argv.as_ptr(), envp.as_ptr());
            libc::_exit(127);
        }
    }

    // Reap intermediate child immediately (it exits right after spawning grandchild).
    // SAFETY: `mid_pid > 0` is our direct child process created above.
    let status = unsafe {
        let mut status: libc::c_int = 0;
        loop {
            let rc = libc::waitpid(mid_pid, &mut status, 0);
            if rc < 0 {
                if *libc::__errno_location() == libc::EINTR {
                    continue;
                }
                return Err(io::Error::last_os_error());
            }
            break status;
        }
    };
    if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "detached sibling intermediate child failed (status={status})"
        )))
    }
}

/// Decoded signal events drained from the `signalfd`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SignalEvents {
    pub reload: bool,
    pub terminate: bool,
}

const HANDLED_SIGNALS: [libc::c_int; 4] = [
    libc::SIGUSR1,
    libc::SIGHUP,
    libc::SIGTERM,
    libc::SIGINT,
];

/// Builds a `sigset_t` containing `SIGUSR1`, `SIGHUP`, `SIGTERM`, and `SIGINT`.
unsafe fn handled_signal_mask() -> io::Result<libc::sigset_t> {
    // SAFETY: Caller invokes POSIX `sigemptyset`/`sigaddset` on stack storage.
    unsafe {
        let mut mask: libc::sigset_t = std::mem::zeroed();
        if libc::sigemptyset(&mut mask) != 0 {
            return Err(io::Error::last_os_error());
        }
        for sig in HANDLED_SIGNALS {
            if libc::sigaddset(&mut mask, sig) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(mask)
    }
}

/// Blocks `SIGUSR1`/`SIGHUP` (live config reload) and `SIGTERM`/`SIGINT` (clean shutdown) on the
/// current thread and returns a non-blocking `O_CLOEXEC` Linux `signalfd`. Restores the previous
/// signal mask if `signalfd()` fails so signals are never left silently blocked.
pub(crate) fn create_signal_fd() -> io::Result<OwnedFd> {
    // SAFETY: `sigemptyset`, `sigaddset`, `pthread_sigmask`, and `signalfd` operate on
    // stack-allocated `sigset_t`; `signalfd` returns a new owned FD on success (>= 0).
    unsafe {
        let mask = handled_signal_mask()?;
        let mut old_mask: libc::sigset_t = std::mem::zeroed();
        let rc = libc::pthread_sigmask(libc::SIG_BLOCK, &mask, &mut old_mask);
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        let fd = libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        if fd < 0 {
            let err = io::Error::last_os_error();
            let _ = libc::pthread_sigmask(libc::SIG_SETMASK, &old_mask, ptr::null_mut());
            return Err(err);
        }
        Ok(OwnedFd::from_raw_fd(fd))
    }
}

/// Unblocks `SIGUSR1`, `SIGHUP`, `SIGTERM`, and `SIGINT` on the current thread (used if
/// registering the `signalfd` in the event loop fails).
pub(crate) fn unblock_handled_signals() {
    // SAFETY: Stack-allocated `sigset_t` passed to `pthread_sigmask(SIG_UNBLOCK)`.
    unsafe {
        if let Ok(mask) = handled_signal_mask() {
            let _ = libc::pthread_sigmask(libc::SIG_UNBLOCK, &mask, ptr::null_mut());
        }
    }
}

/// Spawns `cmd` after clearing the inherited signal mask and restoring default dispositions for
/// `SIGUSR1`/`SIGHUP`/`SIGTERM`/`SIGINT` in the child via async-signal-safe `pre_exec`, so
/// children like `xdg-open` and `fc-match` never inherit `signalfd`'s blocked signal mask.
pub(crate) fn spawn_command_unblocked_signals(
    cmd: &mut std::process::Command,
) -> io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;

    // SAFETY: The `pre_exec` closure runs in the forked child before `exec` and invokes ONLY
    // async-signal-safe POSIX libc functions (`sigemptyset`, `sigprocmask`, `signal`).
    unsafe {
        cmd.pre_exec(|| {
            let mut empty: libc::sigset_t = std::mem::zeroed();
            if libc::sigemptyset(&mut empty) == 0 {
                let _ = libc::sigprocmask(libc::SIG_SETMASK, &empty, ptr::null_mut());
            }
            for sig in HANDLED_SIGNALS {
                let _ = libc::signal(sig, libc::SIG_DFL);
            }
            Ok(())
        });
    }
    cmd.spawn()
}

/// Drains all pending `signalfd_siginfo` records from a non-blocking `signalfd`, classifying
/// reload (`SIGUSR1` / `SIGHUP`) and clean shutdown (`SIGTERM` / `SIGINT`) events.
pub(crate) fn drain_signalfd(fd: BorrowedFd<'_>) -> SignalEvents {
    let mut events = SignalEvents::default();
    // SAFETY: `signalfd_siginfo` is a plain C struct read from a valid open `signalfd`.
    unsafe {
        let mut info: libc::signalfd_siginfo = std::mem::zeroed();
        let size = size_of::<libc::signalfd_siginfo>();
        loop {
            let n = libc::read(
                fd.as_raw_fd(),
                (&mut info as *mut libc::signalfd_siginfo).cast::<libc::c_void>(),
                size,
            );
            if n == size as isize {
                if info.ssi_signo == libc::SIGUSR1 as u32 || info.ssi_signo == libc::SIGHUP as u32 {
                    events.reload = true;
                } else if info.ssi_signo == libc::SIGTERM as u32
                    || info.ssi_signo == libc::SIGINT as u32
                {
                    events.terminate = true;
                }
            } else if n < 0 && *libc::__errno_location() == libc::EINTR {
                continue;
            } else {
                break;
            }
        }
    }
    events
}

/// Enables `O_NONBLOCK` on an open file descriptor while preserving existing status flags.
pub(crate) fn set_nonblocking(fd: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: `fd` is an open borrowed file descriptor for the duration of both `fcntl` calls;
    // `F_GETFL` takes no extra argument and `F_SETFL` takes an `int` status flags bitmask.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Replaces a matching `$HOME` directory prefix with `~` and strips unsafe label characters.
pub fn format_display_cwd(raw_path: &str, home_dir: Option<&str>) -> String {
    const MAX_PATH_CHARS: usize = 256;
    let trimmed = raw_path.trim();
    let (prefix_tilde, rest) = match home_dir {
        Some(home) if trimmed == home => (true, ""),
        Some(home) => match trimmed.strip_prefix(home) {
            Some(tail) if tail.starts_with('/') => (true, tail),
            _ => (false, trimmed),
        },
        None => (false, trimmed),
    };

    let mut out = String::with_capacity((usize::from(prefix_tilde) + rest.len()).min(MAX_PATH_CHARS));
    let mut count = 0usize;
    if prefix_tilde {
        out.push('~');
        count += 1;
    }
    for c in rest.chars() {
        if count >= MAX_PATH_CHARS {
            break;
        }
        if !is_unsafe_label_char(c) {
            out.push(c);
            count += 1;
        }
    }
    let final_trimmed = out.trim();
    if final_trimmed.len() == out.len() {
        out
    } else {
        final_trimmed.to_string()
    }
}

/// Sanitizes untrusted process or terminal labels by stripping control, Bidi override,
/// line/paragraph separator, and invisible format characters before trimming whitespace.
pub fn sanitize_label(raw: &str) -> String {
    const MAX_LABEL_CHARS: usize = 64;
    let mut out: String = raw
        .chars()
        .filter(|&c| !is_unsafe_label_char(c))
        .skip_while(|c| c.is_whitespace())
        .take(MAX_LABEL_CHARS)
        .collect();
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    out
}

/// Returns `true` for control, Bidi override, line/paragraph separator, and invisible format
/// characters that must be stripped from untrusted labels and display paths.
pub const fn is_unsafe_label_char(c: char) -> bool {
    matches!(c, '\u{0000}'..='\u{001F}' | '\u{007F}'..='\u{009F}')
        || is_bidi_override(c)
        || is_invisible_or_line_sep(c)
}

const fn is_bidi_override(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
    )
}

const fn is_invisible_or_line_sep(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200D}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{2060}'..='\u{2064}'
            | '\u{206A}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

fn build_child_env() -> Vec<CString> {
    build_child_env_from(env::vars_os())
}

fn build_child_env_from<I, K, V>(vars_iter: I) -> Vec<CString>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<OsStr>,
    V: AsRef<OsStr>,
{
    let mut vars: Vec<CString> = Vec::new();
    for (k, v) in vars_iter {
        let k = k.as_ref();
        let v = v.as_ref();
        if k == OsStr::new("TERM")
            || k == OsStr::new("COLORTERM")
            || k == OsStr::new("TERM_PROGRAM")
            || k == OsStr::new("TERM_PROGRAM_VERSION")
            || k == OsStr::new("XDG_ACTIVATION_TOKEN")
            || k == OsStr::new("DESKTOP_STARTUP_ID")
            || k == OsStr::new("WAYLAND_SOCKET")
        {
            continue;
        }
        let mut buf = Vec::with_capacity(k.len() + 1 + v.len());
        buf.extend_from_slice(k.as_bytes());
        buf.push(b'=');
        buf.extend_from_slice(v.as_bytes());
        if let Ok(cs) = CString::new(buf) {
            vars.push(cs);
        }
    }
    vars.push(c"TERM=xterm-256color".to_owned());
    vars.push(c"COLORTERM=truecolor".to_owned());
    vars.push(c"TERM_PROGRAM=wls-term".to_owned());
    if let Ok(ver) = CString::new(concat!("TERM_PROGRAM_VERSION=", env!("CARGO_PKG_VERSION"))) {
        vars.push(ver);
    }
    vars
}

/// Parses `/proc/<pid>/stat` (`pid (comm) state ppid pgrp session ...`) safely even when
/// `comm` contains spaces or nested parentheses.
fn parse_proc_stat(stat: &str) -> Option<(&str, libc::pid_t, libc::pid_t)> {
    let open_paren = stat.find('(')?;
    let close_paren = stat.rfind(')')?;
    if close_paren <= open_paren {
        return None;
    }
    let comm = &stat[open_paren + 1..close_paren];
    let after = stat.get(close_paren + 2..)?;
    let mut fields = after.split_whitespace();
    let _state = fields.next()?;
    let _ppid = fields.next()?;
    let pgrp: libc::pid_t = fields.next()?.parse().ok()?;
    let sid: libc::pid_t = fields.next()?.parse().ok()?;
    Some((comm, pgrp, sid))
}

#[derive(Debug, PartialEq, Eq)]
enum SessionComm {
    Found(String),
    EmptyInSession,
    NotFound,
}

fn classify_session_comm(
    stat: &str,
    expected_pgrp: libc::pid_t,
    expected_sid: libc::pid_t,
) -> SessionComm {
    let Some((comm, pgrp, sid)) = parse_proc_stat(stat) else {
        return SessionComm::NotFound;
    };
    if sid != expected_sid || pgrp != expected_pgrp {
        return SessionComm::NotFound;
    }
    let clean = sanitize_label(comm);
    if clean.is_empty() {
        SessionComm::EmptyInSession
    } else {
        SessionComm::Found(clean)
    }
}

/// Reads `comm` for `pid` only if it belongs to both `expected_pgrp` and `expected_sid`
/// (prevents PID-reuse spoofing and avoids falling back to `/proc` scan on empty `comm`).
fn format_proc_path<'a>(buf: &'a mut [u8; 48], pid: libc::pid_t, suffix: &[u8]) -> Option<&'a str> {
    if pid <= 0 {
        return None;
    }
    let mut n = pid as u32;
    let mut digits = [0u8; 16];
    let mut dlen = 0usize;
    while n > 0 {
        digits[dlen] = b'0' + (n % 10) as u8;
        n /= 10;
        dlen += 1;
    }
    let total = 6 + dlen + suffix.len();
    if total > buf.len() {
        return None;
    }
    buf[..6].copy_from_slice(b"/proc/");
    for i in 0..dlen {
        buf[6 + i] = digits[dlen - 1 - i];
    }
    buf[6 + dlen..total].copy_from_slice(suffix);
    std::str::from_utf8(&buf[..total]).ok()
}

fn read_session_comm(
    pid: libc::pid_t,
    expected_pgrp: libc::pid_t,
    expected_sid: libc::pid_t,
) -> SessionComm {
    let mut buf = [0u8; 48];
    let Some(proc_stat) = format_proc_path(&mut buf, pid, b"/stat") else {
        return SessionComm::NotFound;
    };
    let Ok(stat) = fs::read_to_string(proc_stat) else {
        return SessionComm::NotFound;
    };
    classify_session_comm(&stat, expected_pgrp, expected_sid)
}

fn find_process_in_pgrp(
    target_pgrp: libc::pid_t,
    session_id: libc::pid_t,
) -> Option<(libc::pid_t, String)> {
    let entries = fs::read_dir("/proc").ok()?;
    for entry in entries.take(MAX_PROC_SCAN_ENTRIES).flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<libc::pid_t>() else {
            continue;
        };
        let mut buf = [0u8; 48];
        let Some(proc_stat) = format_proc_path(&mut buf, pid, b"/stat") else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(proc_stat) else {
            continue;
        };
        let Some((comm, pgrp, sid)) = parse_proc_stat(&stat) else {
            continue;
        };
        if pgrp == target_pgrp && sid == session_id {
            let clean = sanitize_label(comm);
            if !clean.is_empty() {
                return Some((pid, clean));
            }
        }
    }
    None
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.terminate_process_group();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn drain_pty(pty: &Pty) {
        let mut buf = [0u8; 4096];
        while let Ok(Some(_)) = pty.read(&mut buf) {}
    }

    fn write_all_with_timeout(pty: &Pty, mut data: &[u8], timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !data.is_empty() {
            match pty.write(data) {
                Ok(0) => panic!("unexpected zero-byte PTY write"),
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "timed out writing to PTY");
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("PTY write failed: {e}"),
            }
        }
    }

    fn wait_until<F>(timeout: Duration, mut cond: F) -> bool
    where
        F: FnMut() -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            if cond() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(15));
        }
    }

    #[test]
    fn detects_foreground_job_and_returns_to_idle() {
        let (mut pty, _poll_fd) =
            Pty::spawn_program("/bin/sh", &["-i", "-m"], 80, 24).expect("spawn pty");

        assert!(
            wait_until(Duration::from_secs(2), || {
                drain_pty(&pty);
                pty.foreground_command().is_none()
            }),
            "shell never settled at idle prompt"
        );

        write_all_with_timeout(&pty, b"sleep 0.35\n", Duration::from_secs(2));
        assert!(
            wait_until(Duration::from_secs(2), || {
                drain_pty(&pty);
                pty.foreground_command().as_deref() == Some("sleep")
            }),
            "failed to detect foreground sleep job"
        );

        assert!(
            wait_until(Duration::from_secs(3), || {
                drain_pty(&pty);
                pty.foreground_command().is_none()
            }),
            "foreground job did not return to idle"
        );
    }

    #[test]
    fn strips_control_and_bidi_override_characters() {
        let spoofed = " \x1b]0;evil\x07\u{061C}\u{202E}mivn\r\n ";
        assert_eq!(sanitize_label(spoofed), "]0;evilmivn");
    }

    #[test]
    fn sanitize_label_strips_line_separators_invisible_chars_and_trims_after_filtering() {
        assert_eq!(sanitize_label("\x01   \x01"), "");
        assert_eq!(sanitize_label("\u{200B}"), "");
        assert_eq!(sanitize_label("\u{202E}   \u{202E}"), "");
        assert_eq!(
            sanitize_label("\u{FEFF}  a\u{2028}b\u{2029}c\u{200B}\u{200C}\u{200D}\u{00AD}\u{034F}\u{180E}\u{2060}\u{2064}\u{206A}\u{206F}\u{E0001}\u{E007F}d  \u{FEFF}"),
            "abcd"
        );
        assert_eq!(
            format_display_cwd("/tmp/\u{2028}a\u{2029}b\u{200B}\u{FEFF}", None),
            "/tmp/ab"
        );
        assert_eq!(format_display_cwd("\x01   \x01", None), "");
        assert!(is_unsafe_label_char('\u{2028}'));
        assert!(is_unsafe_label_char('\u{2029}'));
        assert!(is_unsafe_label_char('\u{200B}'));
        assert!(is_unsafe_label_char('\u{FEFF}'));
        assert!(!is_unsafe_label_char('a'));
    }

    #[test]
    fn formats_cwd_with_tilde_and_boundary_safety() {
        assert_eq!(format_display_cwd("/home/ungaro", Some("/home/ungaro")), "~");
        assert_eq!(
            format_display_cwd("/home/ungaro/Projects/wls-term", Some("/home/ungaro")),
            "~/Projects/wls-term"
        );
        // Must not strip prefix when directory name merely starts with home string.
        assert_eq!(
            format_display_cwd("/home/ungaro2/work", Some("/home/ungaro")),
            "/home/ungaro2/work"
        );
    }

    #[test]
    fn tracks_shell_working_directory_changes() {
        let (mut pty, _poll_fd) =
            Pty::spawn_program("/bin/sh", &["-i", "-m"], 80, 24).expect("spawn pty");

        write_all_with_timeout(&pty, b"cd /tmp\n", Duration::from_secs(2));
        assert!(
            wait_until(Duration::from_secs(2), || {
                drain_pty(&pty);
                pty.working_directory().as_deref() == Some("/tmp")
            }),
            "working directory did not update to /tmp"
        );
        assert_eq!(pty.foreground_snapshot(false).1, None);
        assert_eq!(pty.foreground_snapshot(true).1.as_deref(), Some("/tmp"));
    }

    #[test]
    fn parses_proc_stat_with_spaces_and_parentheses() {
        let stat = "1234 (Web (Content)) S 1000 1234 999 0 -1";
        assert_eq!(parse_proc_stat(stat), Some(("Web (Content)", 1234, 999)));
        assert_eq!(parse_proc_stat("malformed"), None);
    }

    #[test]
    fn classifies_session_comm_with_pgrp_sid_and_control_only_checks() {
        let valid = "4200 (nvim) S 4100 4200 4000 0 -1";
        assert_eq!(
            classify_session_comm(valid, 4200, 4000),
            SessionComm::Found("nvim".to_string())
        );
        // Reject mismatched pgrp even when session matches.
        assert_eq!(
            classify_session_comm(valid, 4201, 4000),
            SessionComm::NotFound
        );
        // Reject mismatched session even when pgrp matches.
        assert_eq!(
            classify_session_comm(valid, 4200, 4001),
            SessionComm::NotFound
        );
        // Control-only / Bidi-only comm inside the session & pgrp returns EmptyInSession
        // so foreground_snapshot does not trigger a /proc directory scan.
        let control_only = "4200 (\x1b\x07\u{202E}  ) S 4100 4200 4000 0 -1";
        assert_eq!(
            classify_session_comm(control_only, 4200, 4000),
            SessionComm::EmptyInSession
        );
        // Malformed stat returns NotFound.
        assert_eq!(
            classify_session_comm("malformed", 4200, 4000),
            SessionComm::NotFound
        );
    }

    #[test]
    fn strips_activation_tokens_and_sets_term_program_vars() {
        let env = build_child_env_from([
            (OsStr::new("PATH"), OsStr::new("/usr/bin")),
            (OsStr::new("TERM"), OsStr::new("dumb")),
            (OsStr::new("COLORTERM"), OsStr::new("none")),
            (OsStr::new("TERM_PROGRAM"), OsStr::new("other-term")),
            (OsStr::new("TERM_PROGRAM_VERSION"), OsStr::new("0.0.1")),
            (OsStr::new("XDG_ACTIVATION_TOKEN"), OsStr::new("stale-compositor-token")),
            (OsStr::new("DESKTOP_STARTUP_ID"), OsStr::new("stale-startup-id")),
            (OsStr::new("WAYLAND_SOCKET"), OsStr::from_bytes(b"3\xff")),
        ]);
        let entries: Vec<&str> = env
            .iter()
            .map(|c| c.to_str().expect("utf8 env"))
            .collect();

        assert!(entries.contains(&"PATH=/usr/bin"));
        assert!(entries.contains(&"TERM=xterm-256color"));
        assert!(entries.contains(&"COLORTERM=truecolor"));
        assert!(entries.contains(&"TERM_PROGRAM=wls-term"));
        assert!(
            entries.contains(&concat!("TERM_PROGRAM_VERSION=", env!("CARGO_PKG_VERSION")))
        );
        assert!(!entries.iter().any(|e| e.starts_with("XDG_ACTIVATION_TOKEN=")));
        assert!(!entries.iter().any(|e| e.starts_with("DESKTOP_STARTUP_ID=")));
        assert!(!entries.iter().any(|e| e.starts_with("WAYLAND_SOCKET=")));
        assert_eq!(
            entries.iter().filter(|e| e.starts_with("TERM_PROGRAM=")).count(),
            1
        );
    }

    #[test]
    fn rejects_nul_bytes_in_program_and_args() {
        let err = Pty::spawn_program("/bin/sh\0evil", &[], 80, 24)
            .err()
            .expect("NUL in program should fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = Pty::spawn_program("/bin/sh", &["-c", "echo\0hi"], 80, 24)
            .err()
            .expect("NUL in arg should fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = Pty::spawn_with_options(Some("/bin/sh"), &[], Some("/tmp\0evil"), 80, 24)
            .err()
            .expect("NUL in working_dir should fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn spawn_with_options_sets_working_directory_and_rejects_missing_dir() {
        let err = Pty::spawn_with_options(
            Some("/bin/sh"),
            &["-c", "pwd"],
            Some("/nonexistent/wls-term-missing-dir"),
            80,
            24,
        )
        .err()
        .expect("missing working_dir should fail");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        let (pty, _poll_fd) =
            Pty::spawn_with_options(Some("/bin/sh"), &["-c", "pwd"], Some("/tmp"), 80, 24)
                .expect("spawn with working_dir /tmp");

        let mut out = Vec::new();
        let mut buf = [0u8; 256];
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match pty.read(&mut buf) {
                Ok(Some(n)) => out.extend_from_slice(&buf[..n]),
                Ok(None) => break,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("unexpected PTY read error: {e}"),
            }
        }
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.lines().any(|line| line.trim() == "/tmp"),
            "expected child pwd '/tmp', got: {text:?}"
        );
    }

    #[test]
    fn enables_iutf8_on_spawned_pty() {
        let (pty, _poll_fd) =
            Pty::spawn_program("/bin/sh", &["-i"], 80, 24).expect("spawn pty");
        // SAFETY: `pty.master` is an open PTY master FD and `termios` is initialized by `tcgetattr`.
        let iflag = unsafe {
            let mut termios = MaybeUninit::<libc::termios>::uninit();
            assert_eq!(libc::tcgetattr(pty.master.as_raw_fd(), termios.as_mut_ptr()), 0);
            termios.assume_init().c_iflag
        };
        assert_ne!(iflag & libc::IUTF8, 0, "IUTF8 should be enabled on PTY");
    }

    #[test]
    fn set_nonblocking_makes_pipe_read_return_would_block() {
        use std::os::fd::AsFd;

        let mut fds: [libc::c_int; 2] = [-1, -1];
        // SAFETY: `fds` is a valid 2-element stack buffer for `pipe(2)`.
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        assert_eq!(rc, 0, "pipe creation failed: {}", io::Error::last_os_error());
        // SAFETY: `pipe(2)` succeeded and returned two newly opened owned descriptors.
        let (read_fd, _write_fd) =
            unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };

        set_nonblocking(read_fd.as_fd()).expect("set_nonblocking should succeed on pipe");

        let mut reader = File::from(read_fd);
        let mut buf = [0u8; 16];
        let err = reader
            .read(&mut buf)
            .expect_err("non-blocking read on empty pipe should return WouldBlock");
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn signalfd_receives_sigusr1_and_sigterm_on_calling_thread() {
        use std::os::fd::AsFd;

        // Run inside an isolated thread so blocking/unblocking signals never affects other test threads.
        let handle = thread::spawn(|| {
            let sig_fd = create_signal_fd().expect("create signalfd");
            // Empty drain returns no events.
            assert_eq!(drain_signalfd(sig_fd.as_fd()), SignalEvents::default());

            // Deliver SIGUSR1 strictly to this thread where it is blocked.
            // SAFETY: `pthread_self()` is valid and `SIGUSR1` is blocked by `create_signal_fd()`.
            assert_eq!(unsafe { libc::pthread_kill(libc::pthread_self(), libc::SIGUSR1) }, 0);
            let ev1 = drain_signalfd(sig_fd.as_fd());
            assert!(ev1.reload);
            assert!(!ev1.terminate);

            // Deliver SIGHUP strictly to this thread where it is blocked: must reload, not terminate!
            // SAFETY: `pthread_self()` is valid and `SIGHUP` is blocked by `create_signal_fd()`.
            assert_eq!(unsafe { libc::pthread_kill(libc::pthread_self(), libc::SIGHUP) }, 0);
            let ev_hup = drain_signalfd(sig_fd.as_fd());
            assert!(ev_hup.reload);
            assert!(!ev_hup.terminate);

            // Deliver SIGTERM strictly to this thread where it is blocked.
            // SAFETY: `pthread_self()` is valid and `SIGTERM` is blocked by `create_signal_fd()`.
            assert_eq!(unsafe { libc::pthread_kill(libc::pthread_self(), libc::SIGTERM) }, 0);
            let ev2 = drain_signalfd(sig_fd.as_fd());
            assert!(!ev2.reload);
            assert!(ev2.terminate);

            drop(sig_fd);
            unblock_handled_signals();
        });
        handle.join().expect("signalfd test thread panicked");
    }

    #[test]
    fn terminate_process_group_closes_child_cleanly() {
        let (pty, _poll_fd) =
            Pty::spawn_program("/bin/sh", &["-c", "sleep 30"], 80, 24).expect("spawn sleep");
        // Give the child a moment to execute setsid() + exec.
        thread::sleep(Duration::from_millis(40));
        pty.terminate_process_group();
        let mut buf = [0u8; 64];
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut eof = false;
        while Instant::now() < deadline {
            match pty.read(&mut buf) {
                Ok(None) => {
                    eof = true;
                    break;
                }
                Ok(Some(_)) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("unexpected read error: {e}"),
            }
        }
        assert!(eof, "child process group should terminate after SIGHUP");
    }

    #[test]
    fn build_sibling_args_preserves_config_and_cwd_and_spawn_leaves_no_zombie() {
        let args = build_sibling_args(
            Path::new("/usr/bin/wls-term"),
            Some("/tmp/project"),
            Some(Path::new("/home/alice/.config/wls-term/custom.conf")),
        )
        .expect("build sibling args");
        let strs: Vec<&str> = args
            .iter()
            .map(|c| c.to_str().expect("utf8"))
            .collect();
        assert_eq!(
            strs,
            vec![
                "/usr/bin/wls-term",
                "-c",
                "/home/alice/.config/wls-term/custom.conf",
                "-D",
                "/tmp/project"
            ]
        );

        let args_minimal =
            build_sibling_args(Path::new("/usr/bin/wls-term"), None, None).expect("minimal args");
        assert_eq!(args_minimal.len(), 1);

        // Spawn a real detached process (`/bin/true`) and verify clean immediate return with no zombie.
        if Path::new("/bin/true").is_file() {
            spawn_detached_sibling(Path::new("/bin/true"), None, None)
                .expect("spawn detached /bin/true");
        }
    }

    #[test]
    fn spawn_command_unblocked_signals_clears_inherited_signalfd_mask() {
        let sfd = create_signal_fd().expect("create signalfd");
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "grep '^SigBlk:' /proc/self/status"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let child = spawn_command_unblocked_signals(&mut cmd).expect("spawn child");
        let output = child.wait_with_output().expect("wait child");
        drop(sfd);
        unblock_handled_signals();

        assert!(output.status.success());
        let line = String::from_utf8_lossy(&output.stdout);
        let hex = line
            .split_whitespace()
            .nth(1)
            .expect("SigBlk hex field present");
        let mask = u64::from_str_radix(hex, 16).expect("parse SigBlk hex");
        for sig in HANDLED_SIGNALS {
            let bit = 1u64 << ((sig - 1) as u32);
            assert_eq!(
                mask & bit,
                0,
                "signal {sig} must not remain blocked in spawned child (SigBlk={hex})"
            );
        }
    }
}
