//! Replies as a TCP connection may hand them over, against an instrument that says one thing.

mod bench;

use nexteda_dev_scpi::link::Link;
use nexteda_dev_scpi::{Fault, Kind};
use nexteda_plugin_sdk::instrument::InstrumentCall;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

/// An instrument that answers the first line with `pieces`, a little apart, and the second with
/// an empty error queue, unless it hangs up first.
fn instrument(pieces: &[&[u8]], hangs_up: bool) -> InstrumentCall {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let device = format!("tcp:{}", listener.local_addr().unwrap());
    let pieces: Vec<Vec<u8>> = pieces.iter().map(|p| p.to_vec()).collect();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        lines.next();
        for (at, piece) in pieces.iter().enumerate() {
            if at > 0 {
                std::thread::sleep(Duration::from_millis(20));
            }
            stream.write_all(piece).unwrap();
        }
        if !hangs_up {
            lines.next();
            let _ = stream.write_all(b"0,\"No error\"\n");
        }
    });
    InstrumentCall {
        device,
        ..InstrumentCall::default()
    }
}

fn speak<T>(named: &InstrumentCall, body: impl FnOnce(&mut Link) -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    bench::with_call(named, dir.path(), |call| body(&mut Link::new(call)))
}

#[test]
fn query_block_handles_optional_trailing_newline_and_preserves_next_query() {
    for pieces in [
        &[&b"#14ABCD\n"[..]][..],
        &[b"#14ABCD\r\n"],
        &[b"#14ABCD"],
        &[b"#", b"1", b"4AB", b"CD", b"\r", b"\n"],
        &[b"#", b"14", b"ABCD", b"\n"],
    ] {
        speak(&instrument(pieces, false), |link| {
            let started = Instant::now();
            assert_eq!(link.query_block(":WAVeform:DATA?", 64).unwrap(), b"ABCD");
            // Firmware that omits the newline must not cost a full read timeout per batch.
            assert!(started.elapsed() < Duration::from_secs(1), "{pieces:?}");
            assert_eq!(link.drain_errors().unwrap(), Vec::<String>::new());
        });
    }
}

/// What follows a block and is no end of line belongs to the next reply.
#[test]
fn nothing_but_an_end_of_line_is_taken_after_a_block() {
    speak(&instrument(&[b"#12AB7\r\n"], true), |link| {
        assert_eq!(link.query_block("A?", 64).unwrap(), b"AB");
        assert_eq!(link.query("B?").unwrap(), "7");
    });
}

#[test]
fn a_block_that_is_cut_off_and_one_that_is_none_are_told_apart() {
    for (reply, kind, why) in [
        (&b""[..], Kind::Disconnected, "closed"),
        (b"#", Kind::TruncatedWaveform, "header"),
        (b"#2", Kind::TruncatedWaveform, "header"),
        (b"#21", Kind::TruncatedWaveform, "header"),
        (b"#210ABCDE", Kind::TruncatedWaveform, "after 5 bytes"),
        (b"ERR\n", Kind::BadReply, "0x45"),
        (b"#0", Kind::BadReply, "digit count"),
        (b"#1x", Kind::BadReply, "not a number"),
        (b"#265", Kind::BadReply, "exceeds limit 64"),
    ] {
        let fault: Fault = speak(&instrument(&[reply], true), |link| {
            link.query_block(":WAVeform:DATA?", 64).unwrap_err()
        });
        assert_eq!(fault.kind, kind, "{reply:?}: {}", fault.message);
        assert!(fault.message.contains(why), "{reply:?}: {}", fault.message);
    }
}

#[test]
fn a_line_is_whole_or_no_reply() {
    let line = |pieces: &[&[u8]]| speak(&instrument(pieces, true), |link| link.query("X?"));
    assert_eq!(
        line(&[b"RIGOL ", b"DP832", b"\r\n"]).unwrap(),
        "RIGOL DP832"
    );
    let endless = vec![b'x'; 5000];
    for (pieces, kind) in [
        (&[&b"RIGOL"[..]][..], Kind::Disconnected),
        (&[b"RIGOL\xff\n"], Kind::BadReply),
        (&[&endless], Kind::BadReply),
    ] {
        assert_eq!(line(pieces).unwrap_err().kind, kind);
    }
    assert_eq!(line(&[]).unwrap_err().kind, Kind::Disconnected);
}

/// After something went wrong, what still comes over the old connection is no answer to what is
/// asked next.
#[test]
fn a_late_reply_does_not_follow_to_a_new_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let named = InstrumentCall {
        device: format!("tcp:{}", listener.local_addr().unwrap()),
        ..InstrumentCall::default()
    };
    std::thread::spawn(move || {
        for reply in [&b"1\nlate\n"[..], b"2\n"] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            lines.next();
            stream.write_all(reply).unwrap();
            lines.next();
        }
    });
    speak(&named, |link| {
        assert_eq!(link.query("A?").unwrap(), "1");
        link.reconnect();
        assert_eq!(link.query("B?").unwrap(), "2");
    });
}
