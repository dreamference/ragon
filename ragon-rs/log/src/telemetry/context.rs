//! The trace-context carrier (OBSERVABILITY §2.2): the W3C `traceparent` layout, version 00 only.
//!
//! A carrier that parses is well formed, not trusted. Only a caller that has authenticated the
//! channel it came over and the account may continue it; every other entry starts a [`TraceContext::root`].

use std::io;

/// A trace, the span in it that is the parent of what comes next, and the flags byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceContext {
    trace_id: [u8; 16],
    span_id: [u8; 8],
    flags: u8,
}

/// `N` bytes from lower-case hex of exactly that length, and not all zero.
pub(super) fn id<const N: usize>(hex: &str) -> Option<[u8; N]> {
    if hex.len() != 2 * N {
        return None;
    }
    let digit = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut out = [0; N];
    for (byte, pair) in out.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    (out != [0; N]).then_some(out)
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A nonzero random ID.
fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut out = [0; N];
    while out == [0; N] {
        getrandom::getrandom(&mut out).map_err(|e| io::Error::other(e.to_string()))?;
    }
    Ok(out)
}

/// The name one [`super::Producer`] reports its drops under: 16 hexadecimal digits.
pub(super) fn producer_id() -> io::Result<String> {
    Ok(hex(&random::<8>()?))
}

/// Whether `text` is a name a [`super::Producer`] reports its drops under.
pub fn is_producer_id(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl TraceContext {
    /// Reads one `traceparent` value: 55 characters, version 00, nonzero IDs, nothing after them.
    pub fn parse(header: &str) -> Option<TraceContext> {
        let mut parts = header.split('-');
        let (version, trace, span, flags) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        if version != "00" || parts.next().is_some() {
            return None;
        }
        // The flags may be zero, so they cannot go through `id`; its digits are checked with a 1 in front.
        let [_, flags] = id::<2>(&format!("01{flags}"))?;
        Some(TraceContext {
            trace_id: id(trace)?,
            span_id: id(span)?,
            flags,
        })
    }

    /// A new trace for a request that enters the product here, sampled.
    pub fn root() -> io::Result<TraceContext> {
        Ok(TraceContext {
            trace_id: random()?,
            span_id: random()?,
            flags: 1,
        })
    }

    /// A new span in the same trace; `self` is its parent.
    pub fn child(&self) -> io::Result<TraceContext> {
        Ok(TraceContext {
            span_id: random()?,
            ..*self
        })
    }

    /// The value to send on: version 00, the reserved flag bits cleared.
    pub fn header(&self) -> String {
        format!(
            "00-{}-{}-{:02x}",
            self.trace_id(),
            self.span_id(),
            self.flags & 1
        )
    }

    pub fn trace_id(&self) -> String {
        hex(&self.trace_id)
    }

    pub fn span_id(&self) -> String {
        hex(&self.span_id)
    }

    /// The flags byte as received.
    pub fn flags(&self) -> u8 {
        self.flags
    }

    pub fn sampled(&self) -> bool {
        self.flags & 1 == 1
    }

    pub(super) fn ids(&self) -> ([u8; 16], [u8; 8]) {
        (self.trace_id, self.span_id)
    }
}
