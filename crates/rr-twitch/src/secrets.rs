//! Windows DPAPI (per-user encryption) and hidden console input.

use std::io::{self, BufRead, Write};

/// Encrypts for the current Windows user.
#[cfg(windows)]
pub(crate) fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    dpapi(data, true)
}

#[cfg(windows)]
pub(crate) fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
    dpapi(data, false)
}

#[cfg(windows)]
fn dpapi(data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    // The same extra entropy and description as the Python add-on, so its saved files can be read.
    const ENTROPY: &[u8] = b"RubberRingFollower:TwitchCredentials:v1";
    let blob = |bytes: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let (input, entropy) = (blob(data), blob(ENTROPY));
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let description: Vec<u16> = "Rubber Ring Follower Twitch credentials\0"
        .encode_utf16()
        .collect();
    // SAFETY: the input blobs point to live slices that are only read; `output` is released below.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                description.as_ptr(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success `output` describes a `LocalAlloc`ed buffer of `cbData` bytes.
    let result =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    // SAFETY: freeing exactly that buffer once.
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(result)
}

/// Turns console echo off until dropped.
#[cfg(windows)]
struct NoEcho(windows_sys::Win32::Foundation::HANDLE, u32);

#[cfg(windows)]
impl NoEcho {
    fn new() -> Option<NoEcho> {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
        };
        // SAFETY: querying and changing the mode of this process's console input handle.
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(handle, &mut mode) == 0
                || SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) == 0
            {
                return None;
            }
            Some(NoEcho(handle, mode))
        }
    }
}

#[cfg(windows)]
impl Drop for NoEcho {
    fn drop(&mut self) {
        // SAFETY: restoring the mode read in `new`.
        unsafe { windows_sys::Win32::System::Console::SetConsoleMode(self.0, self.1) };
    }
}

#[cfg(unix)]
struct NoEcho(libc::termios);

#[cfg(unix)]
impl NoEcho {
    fn new() -> Option<NoEcho> {
        // SAFETY: `tcgetattr` fills the structure; it is only used when the call succeeded.
        unsafe {
            let mut settings = std::mem::MaybeUninit::<libc::termios>::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, settings.as_mut_ptr()) != 0 {
                return None;
            }
            let original = settings.assume_init();
            let mut quiet = original;
            quiet.c_lflag &= !libc::ECHO;
            (libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &quiet) == 0)
                .then_some(NoEcho(original))
        }
    }
}

#[cfg(unix)]
impl Drop for NoEcho {
    fn drop(&mut self) {
        // SAFETY: restoring the settings read in `new`.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0) };
    }
}

/// Asks for a secret without showing what is typed.
pub fn read_secret(prompt: &str) -> io::Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let quiet = NoEcho::new();
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    drop(quiet);
    println!();
    Ok(line.trim().to_string())
}
