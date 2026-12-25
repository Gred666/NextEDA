//! The meter's frames, as issue #298 gives them: `AB CD <length> <payload> <sum>`, where the sum is
//! the 16-bit total, high byte first, of every byte before it. A reading is 19 bytes: mode, range,
//! seven bytes of display text, two of bar graph and three of flags; [`crate::meter`] says what
//! they mean.

/// Ask for one reading.
pub const REQUEST: [u8; 6] = [0xAB, 0xCD, 0x03, 0x5E, 0x01, 0xD9];
const HEADER: [u8; 2] = [0xAB, 0xCD];
/// The length byte of a reading.
const LENGTH: u8 = 0x10;
/// Mode, range and the display text.
const KNOWN: usize = 9;
const DISPLAY: std::ops::Range<usize> = 2..KNOWN;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub mode: u8,
    pub range: u8,
    /// The seven display bytes, trimmed.
    pub display: String,
    /// Bar graph (2 bytes) and flags (3 bytes).
    pub rest: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    /// Not a whole frame yet.
    More,
    Frame(Frame),
    /// A whole frame that is not to be believed.
    Bad(String),
}

/// Look for a frame in `bytes`, skipping whatever comes before its header.
pub fn scan(bytes: &[u8]) -> Scan {
    let Some(start) = bytes.windows(2).position(|w| w == HEADER) else {
        return Scan::More;
    };
    let frame = &bytes[start..];
    let Some(&length) = frame.get(2) else {
        return Scan::More;
    };
    let total = 3 + usize::from(length);
    if frame.len() < total {
        return Scan::More;
    }
    if length != LENGTH {
        return Scan::Bad(format!("a frame of length {length} is not a reading"));
    }
    let (body, sum) = frame[..total].split_at(total - 2);
    let expected: u16 = body.iter().map(|b| u16::from(*b)).sum();
    if sum != expected.to_be_bytes() {
        return Scan::Bad("the checksum does not match".to_owned());
    }
    let payload = &body[3..];
    let text = &payload[DISPLAY];
    if !text.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        return Scan::Bad("the display bytes are not text".to_owned());
    }
    Scan::Frame(Frame {
        mode: payload[0],
        range: payload[1],
        display: String::from_utf8_lossy(text).trim().to_owned(),
        rest: payload[KNOWN..].to_vec(),
    })
}

#[cfg(test)]
pub(crate) fn encode(mode: u8, range: u8, display: &str) -> Vec<u8> {
    let mut frame = vec![0xAB, 0xCD, 0x10, mode, range];
    frame.extend_from_slice(format!("{display:>7}").as_bytes());
    frame.extend_from_slice(&[0, 0, 0x30, 0x30, 0x30]);
    let sum: u16 = frame.iter().map(|b| u16::from(*b)).sum();
    frame.extend_from_slice(&sum.to_be_bytes());
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_carries_its_own_sum() {
        let sum: u16 = REQUEST[..4].iter().map(|b| u16::from(*b)).sum();
        assert_eq!(sum.to_be_bytes(), [REQUEST[4], REQUEST[5]]);
    }

    #[test]
    fn a_frame_is_found_after_rubbish_and_only_when_whole() {
        let good = encode(2, 1, "3.299");
        assert_eq!(good.len(), 19);
        let mut bytes = vec![0x00, 0xCD, 0xAB, 0x07];
        bytes.extend_from_slice(&good);
        let Scan::Frame(frame) = scan(&bytes) else {
            panic!("{:?}", scan(&bytes));
        };
        assert_eq!(
            (frame.mode, frame.range, frame.display.as_str()),
            (2, 1, "3.299")
        );
        assert_eq!(frame.rest, [0, 0, 0x30, 0x30, 0x30]);
        for cut in 0..bytes.len() {
            assert_eq!(scan(&bytes[..cut]), Scan::More, "{cut}");
        }
    }

    #[test]
    fn a_frame_that_does_not_add_up_is_refused() {
        let mut flipped = encode(2, 1, "3.299");
        flipped[8] ^= 1;
        assert!(matches!(scan(&flipped), Scan::Bad(why) if why.contains("checksum")));
        assert!(matches!(
            scan(&[0xAB, 0xCD, 0x02, 0x01, 0x7B]),
            Scan::Bad(_)
        ));
        // A whole, correctly summed frame of another length is not a reading.
        let mut long = encode(2, 1, "3.299");
        long[2] = 0x11;
        long.insert(17, 0);
        let sum: u16 = long[..18].iter().map(|b| u16::from(*b)).sum();
        long[18..].copy_from_slice(&sum.to_be_bytes());
        assert!(matches!(scan(&long), Scan::Bad(why) if why.contains("not a reading")));
        let mut binary = encode(2, 1, "3.299");
        binary[5] = 0x07;
        let sum: u16 = binary[..17].iter().map(|b| u16::from(*b)).sum();
        binary[17..].copy_from_slice(&sum.to_be_bytes());
        assert!(matches!(scan(&binary), Scan::Bad(why) if why.contains("not text")));
    }
}
