#[cfg(unix)]
use std::{
    io::{self, IsTerminal, Read, Write},
    sync::OnceLock,
    time::{Duration, Instant},
};

#[cfg(unix)]
use crate::pager::RawTerminalMode;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ImageCapabilities {
    pub(crate) iterm2: bool,
    pub(crate) kitty: bool,
    pub(crate) sixel: bool,
}

// Primary DA both advertises Sixel and marks the end of the probe.
#[cfg(unix)]
const QUERY: &[u8] =
    b"\x1b]1337;Capabilities\x1b\\\x1b_Gi=314159,a=q,t=d,f=24,s=1,v=1;AAAA\x1b\\\x1b[c";
#[cfg(unix)]
const KITTY_REPLY: &[u8] = b"\x1b_Gi=314159;";
#[cfg(unix)]
const FEATURE_REPLY: &[u8] = b"\x1b]1337;Capabilities=";
#[cfg(unix)]
const DEVICE_ATTRIBUTES_REPLY: &[u8] = b"\x1b[?";
#[cfg(unix)]
const ST: &[u8] = b"\x1b\\";
#[cfg(unix)]
const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

#[cfg(unix)]
pub(crate) fn detect(pending_input: &mut Vec<u8>) -> ImageCapabilities {
    static SUPPORT: OnceLock<ImageCapabilities> = OnceLock::new();

    let stdin = io::stdin();
    if !stdin.is_terminal()
        || !io::stdout().is_terminal()
        || std::env::var("KAT_DISABLE_TERMINAL_QUERIES").is_ok_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "" | "1" | "true" | "yes" | "on"
            )
        })
    {
        return ImageCapabilities::default();
    }

    *SUPPORT.get_or_init(|| {
        let Ok(_raw_mode) = RawTerminalMode::enable() else {
            return ImageCapabilities::default();
        };
        let mut stdout = io::stdout().lock();
        if stdout
            .write_all(QUERY)
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return ImageCapabilities::default();
        }

        read_response(&mut stdin.lock(), pending_input)
    })
}

#[cfg(not(unix))]
pub(crate) fn detect(_pending_input: &mut Vec<u8>) -> ImageCapabilities {
    ImageCapabilities::default()
}

#[cfg(unix)]
fn read_response(input: &mut impl Read, pending_input: &mut Vec<u8>) -> ImageCapabilities {
    let start = pending_input.len();
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut caps = ImageCapabilities::default();
    let mut byte = [0];

    while Instant::now() < deadline && matches!(input.read(&mut byte), Ok(1)) {
        pending_input.push(byte[0]);
        let response = &pending_input[start..];

        if let Some((offset, body)) = framed_response(response, KITTY_REPLY, ST) {
            caps.kitty |= body == b"OK";
            pending_input.truncate(start + offset);
        } else if let Some((offset, body)) = framed_response(response, FEATURE_REPLY, ST)
            .or_else(|| framed_response(response, FEATURE_REPLY, b"\x07"))
        {
            let features = body
                .split(|byte| !byte.is_ascii_alphanumeric())
                .next()
                .unwrap_or_default();
            for feature in feature_codes(features) {
                caps.iterm2 |= feature == b"F";
                caps.sixel |= feature == b"Sx";
            }
            pending_input.truncate(start + offset);
        } else if let Some((offset, body)) =
            framed_response(response, DEVICE_ATTRIBUTES_REPLY, b"c")
            && !body.is_empty()
            && body
                .iter()
                .all(|byte| byte.is_ascii_digit() || *byte == b';')
        {
            // The first parameter is the terminal class, not a feature code.
            caps.sixel |= body
                .split(|byte| *byte == b';')
                .skip(1)
                .any(|code| code == b"4");
            pending_input.truncate(start + offset);
            break;
        }
    }

    // Keep a partially received terminal reply out of the browser's key parser.
    for prefix in [KITTY_REPLY, FEATURE_REPLY, DEVICE_ATTRIBUTES_REPLY] {
        if let Some(offset) = pending_input[start..]
            .windows(prefix.len())
            .rposition(|part| part == prefix)
        {
            pending_input.truncate(start + offset);
        }
    }

    caps
}

#[cfg(unix)]
fn feature_codes(features: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut remaining = features;
    std::iter::from_fn(move || {
        if !remaining.first().is_some_and(u8::is_ascii_uppercase) {
            return None;
        }
        let end = remaining[1..]
            .iter()
            .position(u8::is_ascii_uppercase)
            .map_or(remaining.len(), |index| index + 1);
        let (code, rest) = remaining.split_at(end);
        remaining = rest;
        Some(code)
    })
}

#[cfg(unix)]
fn framed_response<'a>(response: &'a [u8], prefix: &[u8], end: &[u8]) -> Option<(usize, &'a [u8])> {
    let response = response.strip_suffix(end)?;
    let offset = response
        .windows(prefix.len())
        .rposition(|part| part == prefix)?;
    let body = &response[offset + prefix.len()..];
    (!body.contains(&0x1b)).then_some((offset, body))
}

#[cfg(all(test, unix))]
mod tests {
    use super::{ImageCapabilities, read_response};

    #[test]
    fn matches_replies_and_preserves_keys_before_device_attributes() {
        let mut input: &[u8] =
            b"j\x1b]1337;Capabilities=T1CwF\x1b\\\x1b_Gi=314159;OK\x1b\\k\x1b[?62;4cq";
        let mut pending = Vec::new();
        assert_eq!(
            read_response(&mut input, &mut pending),
            ImageCapabilities {
                iterm2: true,
                kitty: true,
                sixel: true
            },
        );
        assert_eq!(pending, b"jk");
        assert_eq!(input, b"q");
    }

    #[test]
    fn only_complete_feature_codes_count() {
        let input: &[u8] = b"\x1b]1337;Capabilities=FoF1Sx;F\x07\x1b[?4;6c";
        assert_eq!(
            read_response(&mut &input[..], &mut Vec::new()),
            ImageCapabilities {
                sixel: true,
                ..ImageCapabilities::default()
            },
        );
    }

    #[test]
    fn primary_da_advertises_sixel_without_other_replies() {
        let input: &[u8] = b"\x1b[?64;1;4;6c";
        assert_eq!(
            read_response(&mut &input[..], &mut Vec::new()),
            ImageCapabilities {
                sixel: true,
                ..ImageCapabilities::default()
            },
        );
    }

    #[test]
    fn da_without_a_successful_matching_kitty_reply_ends_probe() {
        for reply in [
            b"\x1b[?1;2c".as_slice(),
            b"\x1b_Gi=314159;EINVAL\x1b\\\x1b[?1;2c",
            b"\x1b_Gi=12;OK\x1b\\\x1b[?1;2c",
            b"\x1b[?4;6c",
        ] {
            assert_eq!(
                read_response(&mut &reply[..], &mut Vec::new()),
                ImageCapabilities::default()
            );
        }
    }
}
