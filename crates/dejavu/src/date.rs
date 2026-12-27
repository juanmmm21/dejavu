//! El día en que cree estar el programa.

/// Las fechas desde el 2200 las usa el trazador para apuntar (`FileTimes`), y con las del primer año el ordenador
/// habría arrancado antes de 1970.
const YEARS: std::ops::Range<u64> = 1971..2200;

/// Segundos desde 1970 hasta que empieza un día escrito como `2026-01-31`.
pub fn seconds(text: &str) -> Result<u64, String> {
    parse(text).ok_or_else(|| {
        let (first, last) = (YEARS.start, YEARS.end - 1);
        format!("it must be a day like 2026-01-31, from {first} to {last}")
    })
}

fn parse(text: &str) -> Option<u64> {
    let shaped = text.len() == 10
        && text.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    if !shaped {
        return None;
    }
    let year = text[..4].parse().ok()?;
    let month: usize = text[5..7].parse().ok()?;
    let day: u64 = text[8..].parse().ok()?;
    let lengths = months(year);
    if !YEARS.contains(&year) || !(1..=*lengths.get(month.checked_sub(1)?)?).contains(&day) {
        return None;
    }
    let years: u64 = (1970..year)
        .map(|year| months(year).iter().sum::<u64>())
        .sum();
    let days = years + lengths[..month - 1].iter().sum::<u64>() + day - 1;
    Some(days * 24 * 60 * 60)
}

fn months(year: u64) -> [u64; 12] {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_its_first_second() {
        for (day, expected) in [
            ("1971-01-01", 31_536_000),
            ("2000-03-01", 951_868_800),
            ("2024-02-29", 1_709_164_800),
            ("2026-01-01", dj_core::REALTIME_START.as_secs()),
            ("2199-12-31", 7_258_032_000),
        ] {
            assert_eq!(seconds(day), Ok(expected), "{day}");
        }
    }

    #[test]
    fn what_is_not_a_day_is_refused() {
        for text in [
            "",
            "2026",
            "2026-1-1",
            "2026-00-10",
            "2026-13-01",
            "2026-02-29",
            "2100-02-29",
            "2026-01-00",
            "2026-04-31",
            "1970-12-31",
            "2200-01-01",
            "2026/01/01",
            "+026-01-01",
            "2026-01-0\u{e9}",
        ] {
            assert!(seconds(text).is_err(), "{text}");
        }
    }
}
