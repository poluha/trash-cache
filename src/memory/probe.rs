use super::*;
use std::{
    fs::File,
    io::{self, Write},
    time::UNIX_EPOCH,
};

const FILE: &str = "/System/Library/Fonts/AppleSDGothicNeo.ttc";
const TWO: Duration = Duration::from_secs(2);
const MINUTE: Duration = Duration::from_secs(60);

fn read_file() -> io::Result<(u64, Duration)> {
    let start = Instant::now();
    let mut file = File::open(FILE)?;
    let count = io::copy(&mut file, &mut io::sink())?;
    Ok((count, start.elapsed()))
}
fn stamp(t: SystemTime) -> u128 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()
}
fn sample_line(what: &str, t: SystemTime, s: Sample) {
    let n = |v: Option<u64>| v.map_or("NA".into(), |x| x.to_string());
    println!(
        "{what} {} free={} compressed={} swap={} pressure={}",
        stamp(t),
        n(s.free),
        n(s.compressed),
        n(s.swap),
        s.pressure.map_or("NA", Pressure::label)
    );
}

struct Trial {
    baseline: Vec<(SystemTime, Sample)>,
    end: SystemTime,
    after: Sample,
    minute: Sample,
    read: Duration,
    wait: Duration,
}

fn trial(source: &Mac, purge: bool, delay: Option<Duration>) -> Result<Trial, String> {
    for _ in 0..2 {
        read_file().map_err(|e| e.to_string())?;
    }
    println!(
        "{}: {}",
        if purge {
            "Сброс"
        } else {
            "Контроль"
        },
        stamp(SystemTime::now())
    );
    io::stdout().flush().ok();
    let (baseline, end, after, clock, wait) = if purge {
        let result = run(source).map_err(|e| e.label().to_string())?;
        let clock = Instant::now() - (result.elapsed - result.command_time);
        (
            vec![(result.start, result.before)],
            result.start + result.command_time,
            result.after,
            clock,
            result.command_time,
        )
    } else {
        // In the control-first pair choose a matched baseline afterwards
        // from the last 30 seconds, without a second purge.
        let delay = delay.unwrap_or(Duration::from_secs(30));
        let mut history = vec![];
        let deadline = Instant::now() + delay;
        loop {
            let point = source.sample();
            history.push((SystemTime::now(), point));
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            source.wait(left.min(Duration::from_millis(100)));
        }
        let end = SystemTime::now();
        let clock = Instant::now();
        source.wait(TWO);
        (history, end, source.sample(), clock, delay)
    };
    let (bytes, read) = read_file().map_err(|e| e.to_string())?;
    sample_line("+2s", end + TWO, after);
    println!(
        "read_bytes={bytes} read_us={} interval_ms={}",
        read.as_micros(),
        wait.as_millis()
    );
    io::stdout().flush().ok();
    source.wait(MINUTE.saturating_sub(clock.elapsed()));
    let minute = source.sample();
    sample_line("+60s", SystemTime::now(), minute);
    io::stdout().flush().ok();
    Ok(Trial {
        baseline,
        end,
        after,
        minute,
        read,
        wait,
    })
}

fn evaluate(p: &Trial, c: &Trial) -> Result<bool, String> {
    let &(time, base) = c
        .baseline
        .iter()
        .min_by_key(|(t, _)| {
            c.end
                .duration_since(*t)
                .unwrap_or_default()
                .abs_diff(p.wait)
        })
        .unwrap();
    let actual = c.end.duration_since(time).unwrap_or_default();
    let start = p.baseline[0];
    sample_line("control_before", time, base);
    sample_line("purge_before", start.0, start.1);
    let change = |a: Sample, b: Sample| -> Result<i128, String> {
        Ok(i128::from(b.free.ok_or("Нет замера")?) - i128::from(a.free.ok_or("Нет замера")?))
    };
    let treatment = change(start.1, p.minute)?;
    let control = change(base, c.minute)?;
    let advantage = treatment - control;
    let valid = actual.abs_diff(p.wait) <= Duration::from_millis(150);
    let ok = valid
        && treatment > 0
        && advantage >= i128::from(100 * MIB)
        && p.minute
            .pressure
            .zip(c.minute.pressure)
            .is_some_and(|(x, y)| x <= y);
    println!(
        "matched_control_ms={} purge_ms={} valid={} control60={} purge60={} advantage={} purge2={} control2={} read_diff_us={} pass={}",
        actual.as_millis(),
        p.wait.as_millis(),
        valid,
        delta(control),
        delta(treatment),
        delta(advantage),
        delta(change(start.1, p.after)?),
        delta(change(base, c.after)?),
        p.read.as_micros() as i128 - c.read.as_micros() as i128,
        ok
    );
    Ok(ok)
}

pub fn cli(benchmark: bool) -> Result<(), String> {
    let source = Mac(physical());
    println!("total_bytes={:?}", source.0);
    sample_line("now", SystemTime::now(), source.sample());
    if !benchmark {
        return Ok(());
    }
    if !std::env::args_os()
        .skip(2)
        .eq([std::ffi::OsStr::new("--confirm-three")])
    {
        return Err("Для трёх сбросов требуется явный аргумент --confirm-three.".into());
    }
    println!("file={FILE} warmups=2 units=bytes time=unix_ms");
    let mut passed = 0;
    for pair in 1..=3 {
        println!("Пара {pair}");
        let (p, c) = if pair == 2 {
            let c = trial(&source, false, None)?;
            (trial(&source, true, None)?, c)
        } else {
            let p = trial(&source, true, None)?;
            let c = trial(&source, false, Some(p.wait))?;
            (p, c)
        };
        passed += u8::from(evaluate(&p, &c)?);
    }
    println!("passed={passed}/3 threshold_met={}", passed >= 2);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example(change: i64, pressure: Option<Pressure>) -> Trial {
        let initial = Sample {
            free: Some(200 * MIB),
            pressure: Some(Pressure::Warning),
            ..Sample::default()
        };
        let end = Sample {
            free: Some((200 + change) as u64 * MIB),
            pressure,
            ..Sample::default()
        };
        Trial {
            baseline: vec![(UNIX_EPOCH, initial)],
            end: UNIX_EPOCH + TWO,
            after: initial,
            minute: end,
            read: Duration::ZERO,
            wait: TWO,
        }
    }
    #[test]
    fn criterion_needs_gain_over_control_and_no_extra_pressure() {
        let c = example(8, Some(Pressure::Warning));
        assert!(evaluate(&example(108, Some(Pressure::Warning)), &c).unwrap());
        assert!(!evaluate(&example(107, Some(Pressure::Normal)), &c).unwrap());
        assert!(!evaluate(&example(200, Some(Pressure::Critical)), &c).unwrap());
        assert!(!evaluate(&example(200, None), &c).unwrap());
        assert!(
            !evaluate(
                &example(0, Some(Pressure::Normal)),
                &example(-150, Some(Pressure::Normal))
            )
            .unwrap()
        );
        let mut unmatched = example(200, Some(Pressure::Warning));
        unmatched.wait = Duration::from_secs(8);
        assert!(!evaluate(&unmatched, &c).unwrap());
    }
}
