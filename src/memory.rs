pub mod probe;
mod system;
use std::time::{Duration, Instant, SystemTime};
pub use system::{Mac, physical};
const MIB: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    Normal,
    Warning,
    Critical,
}
impl Pressure {
    fn decode(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Normal),
            2 => Some(Self::Warning),
            4 => Some(Self::Critical),
            _ => None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Normal => "Нормальная",
            Self::Warning => "Повышенная",
            Self::Critical => "Критическая",
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Sample {
    pub free: Option<u64>,
    pub compressed: Option<u64>,
    pub swap: Option<u64>,
    pub pressure: Option<Pressure>,
}

fn calculate(
    free: u32,
    speculative: u32,
    compressed: u32,
    page_size: u64,
    total: Option<u64>,
) -> (Option<u64>, Option<u64>) {
    let bytes = |n: u32| {
        u64::from(n)
            .checked_mul(page_size)
            .filter(|v| page_size.is_power_of_two() && total.is_none_or(|t| *v <= t))
    };
    (
        free.checked_sub(speculative).and_then(bytes),
        bytes(compressed),
    )
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Failure {
    NoBaseline,
    Missing,
    Cancelled,
    Denied,
    Launch,
    Command,
    NoResult,
}
impl Failure {
    fn label(self) -> &'static str {
        match self {
            Self::NoBaseline => "Нет данных о свободной памяти. Сброс не запущен.",
            Self::Missing => "Системная команда /usr/sbin/purge отсутствует.",
            Self::Cancelled => "Отменено",
            Self::Denied => "Нет разрешения",
            Self::Launch => "Не удалось запустить системный запрос разрешения.",
            Self::Command => "Команда purge завершилась с ошибкой.",
            Self::NoResult => "Команда выполнена. Не удалось измерить результат",
        }
    }
}

pub trait Source {
    fn sample(&self) -> Sample;
    fn purge(&self) -> Result<(), Failure>;
    fn wait(&self, duration: Duration);
}

struct ResultPair {
    start: SystemTime,
    before: Sample,
    after: Sample,
    elapsed: Duration,
    command_time: Duration,
}

fn run(source: &impl Source) -> Result<ResultPair, Failure> {
    let before = source.sample();
    before.free.ok_or(Failure::NoBaseline)?;
    let start = SystemTime::now();
    let clock = Instant::now();
    source.purge()?;
    let command_time = clock.elapsed();
    source.wait(Duration::from_secs(2));
    let after = source.sample();
    after.free.ok_or(Failure::NoResult)?;
    Ok(ResultPair {
        start,
        before,
        after,
        elapsed: clock.elapsed(),
        command_time,
    })
}

fn delta(bytes: i128) -> String {
    let m = i128::from(MIB);
    match bytes {
        0 => "0 МиБ".to_owned(),
        x if x.abs() < m => if x > 0 {
            "рост менее 1 МиБ"
        } else {
            "снижение менее 1 МиБ"
        }
        .to_owned(),
        x => format!(
            "{}{} МиБ",
            if x > 0 { "+" } else { "−" },
            (x.abs() + m / 2) / m
        ),
    }
}

// AppKit reads this value on the main thread. An unknown counter must stay
// distinguishable from a real reading of zero (especially for swap).
#[repr(C)]
struct LiveReading {
    free: u64,
    compressed: u64,
    swap: u64,
    level: u32,
}

#[unsafe(no_mangle)]
extern "C" fn ram_total() -> u64 {
    physical().unwrap_or(u64::MAX)
}

#[unsafe(no_mangle)]
extern "C" fn ram_read(total: u64) -> LiveReading {
    let point = Mac((total != u64::MAX).then_some(total)).sample();
    LiveReading {
        free: point.free.unwrap_or(u64::MAX),
        compressed: point.compressed.unwrap_or(u64::MAX),
        swap: point.swap.unwrap_or(u64::MAX),
        level: match point.pressure {
            None => 0,
            Some(Pressure::Normal) => 1,
            Some(Pressure::Warning) => 2,
            Some(Pressure::Critical) => 4,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Fake {
        readings: [Option<u64>; 2],
        command: Result<(), Failure>,
        reads: Cell<usize>,
        calls: Cell<usize>,
        waited: Cell<Duration>,
    }
    impl Fake {
        fn new(readings: [Option<u64>; 2], command: Result<(), Failure>) -> Self {
            Self {
                readings,
                command,
                reads: Cell::new(0),
                calls: Cell::new(0),
                waited: Cell::new(Duration::ZERO),
            }
        }
    }
    impl Source for Fake {
        fn sample(&self) -> Sample {
            let i = self.reads.get();
            self.reads.set(i + 1);
            Sample {
                free: self.readings[i],
                ..Default::default()
            }
        }
        fn purge(&self) -> Result<(), Failure> {
            self.calls.set(self.calls.get() + 1);
            self.command
        }
        fn wait(&self, duration: Duration) {
            self.waited.set(self.waited.get() + duration)
        }
    }

    #[test]
    fn successful_measurement_waits_two_seconds_and_uses_signed_deltas() {
        for (end, change) in [(692, "+512 МиБ"), (180, "0 МиБ"), (116, "−64 МиБ")] {
            let fake = Fake::new([Some(180 * MIB), Some(end * MIB)], Ok(()));
            let result = run(&fake).unwrap();
            let bytes =
                i128::from(result.after.free.unwrap()) - i128::from(result.before.free.unwrap());
            assert_eq!(delta(bytes), change);
            assert_eq!(fake.calls.get(), 1);
            assert_eq!(fake.reads.get(), 2);
            assert_eq!(fake.waited.get(), Duration::from_secs(2));
        }
        assert_eq!(delta(1), "рост менее 1 МиБ");
        assert_eq!(delta(-1), "снижение менее 1 МиБ");
        assert_eq!(delta(i128::from(MIB) - 1), "рост менее 1 МиБ");
        assert_eq!(delta(-i128::from(MIB) * 3 / 2), "−2 МиБ");
    }

    #[test]
    fn missing_before_blocks_purge_and_missing_after_reports_no_delta() {
        let fake = Fake::new([None, Some(0)], Ok(()));
        assert_eq!(run(&fake).err(), Some(Failure::NoBaseline));
        assert_eq!(fake.calls.get(), 0);
        let fake = Fake::new([Some(0), None], Ok(()));
        assert_eq!(run(&fake).err(), Some(Failure::NoResult));
        assert_eq!(fake.calls.get(), 1);
        assert_eq!(fake.reads.get(), 2);
    }

    #[test]
    fn failures_are_reported_without_retry_or_fabricating_a_result() {
        for e in [
            Failure::Missing,
            Failure::Cancelled,
            Failure::Denied,
            Failure::Launch,
            Failure::Command,
        ] {
            let fake = Fake::new([Some(1), None], Err(e));
            assert_eq!(run(&fake).err(), Some(e));
            assert_eq!(fake.calls.get(), 1);
            assert_eq!(fake.reads.get(), 1);
            assert_eq!(fake.waited.get(), Duration::ZERO);
        }
        assert_eq!(
            system::classify(false, "User canceled. (-128)"),
            Err(Failure::Cancelled)
        );
        assert_eq!(
            system::classify(false, "Отказано в доступе (-60005)"),
            Err(Failure::Denied)
        );
        assert_eq!(
            system::classify(false, "purge: unexpected failure (1)"),
            Err(Failure::Command)
        );
        assert_eq!(system::classify(true, ""), Ok(()));
    }

    #[test]
    fn excludes_speculative_pages_and_handles_bad_counters() {
        assert_eq!(
            calculate(20, 8, 7, 16384, None),
            (Some(12 * 16384), Some(7 * 16384))
        );
        assert_eq!(calculate(4, 5, 7, 4096, None), (None, Some(7 * 4096)));
        assert_eq!(calculate(100, 0, 1, 4096, Some(4096)), (None, Some(4096)));
        assert_eq!(calculate(2, 0, 3, 0, None), (None, None));
        for (value, pressure) in [
            (1, Pressure::Normal),
            (2, Pressure::Warning),
            (4, Pressure::Critical),
        ] {
            assert_eq!(Pressure::decode(value), Some(pressure));
        }
        assert_eq!(Pressure::decode(0), None);
        assert_eq!(Pressure::decode(3), None);
    }
}
