// SPDX-License-Identifier: Apache-2.0 OR MIT
// Copyright (c) 2023 - 2026 HTTP Handle

//! Reads the `notAfter` date out of a DER-encoded X.509 certificate.
//!
//! Only the path to `tbsCertificate.validity.notAfter` is walked, with
//! every length checked, so no ASN.1 dependency is needed.

use crate::conditional::days_from_civil;

const SEQUENCE: u8 = 0x30;
const EXPLICIT_VERSION: u8 = 0xA0;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;

/// One DER element: its tag, its contents, and the bytes after it.
fn element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = length(first, rest)?;
    (rest.len() >= length).then(|| {
        let (body, rest) = rest.split_at(length);
        (tag, body, rest)
    })
}

/// The element length that starts with `first`, short or long form
/// (up to four length bytes).
fn length(first: u8, rest: &[u8]) -> Option<(usize, &[u8])> {
    if first < 0x80 {
        return Some((usize::from(first), rest));
    }
    let count = usize::from(first & 0x7f);
    if count == 0 || count > 4 || rest.len() < count {
        return None;
    }
    let (bytes, rest) = rest.split_at(count);
    let value = bytes
        .iter()
        .fold(0_usize, |acc, b| (acc << 8) | usize::from(*b));
    Some((value, rest))
}

/// The contents of the SEQUENCE at the start of `input`.
fn sequence(input: &[u8]) -> Option<&[u8]> {
    match element(input)? {
        (SEQUENCE, body, _) => Some(body),
        _ => None,
    }
}

/// `notAfter` of the certificate, in seconds since the Unix epoch.
pub(crate) fn not_after(der: &[u8]) -> Option<u64> {
    let tbs = sequence(sequence(der)?)?;
    let (tag, _, after_version) = element(tbs)?;
    let mut rest = if tag == EXPLICIT_VERSION {
        after_version
    } else {
        tbs
    };
    // serialNumber, signature, issuer.
    for _ in 0..3 {
        rest = element(rest)?.2;
    }
    let validity = sequence(rest)?;
    let (_, _, after_not_before) = element(validity)?;
    let (tag, time, _) = element(after_not_before)?;
    parse_time(tag, time)
}

/// `UTCTime` (`YYMMDDHHMMSSZ`) or `GeneralizedTime`
/// (`YYYYMMDDHHMMSSZ`) to Unix seconds. Dates before 1970 are refused.
pub(crate) fn parse_time(tag: u8, value: &[u8]) -> Option<u64> {
    let digits = value.strip_suffix(b"Z")?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let (year, rest) = split_year(tag, digits)?;
    let field = |index: usize| number(&rest[index * 2..index * 2 + 2]);
    to_unix(year, [field(0), field(1), field(2), field(3), field(4)])
}

/// The four-digit year and the `MMDDHHMMSS` digits after it.
fn split_year(tag: u8, digits: &[u8]) -> Option<(u64, &[u8])> {
    match (tag, digits.len()) {
        (UTC_TIME, 12) => {
            let yy = number(&digits[..2]);
            let century = if yy >= 50 { 1900 } else { 2000 };
            Some((century + yy, &digits[2..]))
        }
        (GENERALIZED_TIME, 14) => {
            Some((number(&digits[..4]), &digits[4..]))
        }
        _ => None,
    }
}

/// `[month, day, hour, minute, second]` of `year` to Unix seconds.
fn to_unix(
    year: u64,
    [month, day, hour, minute, second]: [u64; 5],
) -> Option<u64> {
    let valid = year >= 1970
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second < 61;
    valid.then(|| {
        days_from_civil(year, month, day) * 86_400
            + hour * 3_600
            + minute * 60
            + second
    })
}

/// ASCII digits to a number; callers check the digits first.
fn number(digits: &[u8]) -> u64 {
    digits
        .iter()
        .fold(0, |acc, d| acc * 10 + u64::from(d - b'0'))
}
