//! The Support page of the clients whose payment Stripe's checkout page takes in the browser (the desktop,
//! the terminal, the iPhone): money and days as they are written, the country a choice starts in, and starting a
//! payment.

use nori_core::client::{Client, NetResult};
use nori_core::support::{support_look_again_ms, SupportChoice, SupportCurrency};
use nori_core::transport::block_on;
use std::sync::Mutex;
use std::time::Duration;

/// `minor` units of `c` as English writes money: "€10", "$12.50", "40 zł", "CHF 5", "1,000 Kč"; whole
/// amounts without decimals.
pub fn money(minor: u64, c: &SupportCurrency) -> String {
    let number = number(minor, c);
    match c.code.as_str() {
        "EUR" => format!("€{number}"),
        "USD" => format!("${number}"),
        "GBP" => format!("£{number}"),
        "JPY" => format!("¥{number}"),
        "CAD" => format!("CA${number}"),
        "AUD" => format!("A${number}"),
        "PLN" => format!("{number} zł"),
        "CZK" => format!("{number} Kč"),
        "SEK" | "NOK" | "DKK" => format!("{number} kr"),
        code => format!("{code} {number}"),
    }
}

/// Currency `code`'s English name: "Euro", "Polish Zloty"; the code itself for one not offered.
pub fn currency_name(code: &str) -> &str {
    match code {
        "EUR" => "Euro",
        "USD" => "US Dollar",
        "GBP" => "British Pound",
        "PLN" => "Polish Zloty",
        "CHF" => "Swiss Franc",
        "CZK" => "Czech Koruna",
        "SEK" => "Swedish Krona",
        "NOK" => "Norwegian Krone",
        "DKK" => "Danish Krone",
        "CAD" => "Canadian Dollar",
        "AUD" => "Australian Dollar",
        "JPY" => "Japanese Yen",
        other => other,
    }
}

/// `minor` units of `c` as a plain number, grouped by thousands: "40", "1,000", "12.50".
pub fn number(minor: u64, c: &SupportCurrency) -> String {
    let scale = 10u64.pow(c.digits as u32);
    let whole = (minor / scale).to_string();
    let mut grouped = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    match minor % scale {
        0 => grouped,
        part => format!("{grouped}.{part:0width$}", width = c.digits as usize),
    }
}

/// The country `lang` names, a POSIX locale such as `pl_PL.UTF-8`: "PL"; empty when it names none.
pub fn region(lang: &str) -> String {
    lang.split(['.', '@']).next().and_then(|l| l.split_once('_')).map_or_else(String::new, |(_, r)| r.to_ascii_uppercase())
}

/// The country this computer's locale names (`LC_ALL`, `LC_MONETARY`, then `LANG`); empty when none does.
pub fn region_here() -> String {
    ["LC_ALL", "LC_MONETARY", "LANG"].into_iter().filter_map(|v| std::env::var(v).ok()).map(|l| region(&l)).find(|r| !r.is_empty()).unwrap_or_default()
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// Unix seconds `s` as English writes a day of the year, by this computer's clock: "December 20".
pub fn day(s: i64) -> String {
    let (month, day) = nori_look::theme::utc_date(s + nori_core::library::local_offset_s(s));
    format!("{} {day}", MONTHS[month as usize - 1])
}

/// Starts paying what `choice` comes to on Stripe's checkout page: the page's address, for the browser.
/// None while nothing payable is chosen. `southern`: this side of the equator is, for the season stamped.
pub fn checkout(client: &Client, choice: &SupportChoice, southern: bool) -> NetResult<Option<String>> {
    let Some(amount) = choice.amount else { return Ok(None) };
    let started = block_on(client.support_start(choice.currency.code.clone(), amount, choice.cadence, southern, None))?;
    looking().given = Some(client.support_seals());
    Ok(Some(started.url))
}

/// The payment given last whose seal has not come, and which [`refresh`] is the newest.
struct Looking {
    /// How many seals there were as the checkout page opened.
    given: Option<usize>,
    refresh: u64,
}

static LOOKING: Mutex<Looking> = Mutex::new(Looking { given: None, refresh: 0 });

/// Asks what this app has paid, on this thread, telling `changed` after each answer. While a payment given in
/// the browser has no seal yet it asks again for a minute at most (`support_look_again_ms`), as a bank can
/// confirm one a little late; a newer call takes over from this one, and [`left`] ends it.
pub fn refresh(client: &Client, changed: impl Fn()) {
    refresh_with(|| block_on(client.support_refresh()).is_ok(), || client.support_seals(), std::thread::sleep, changed);
}

/// The Support page is off the screen: a [`refresh`] still asking stops. The payment it waits for is looked
/// for again as the page comes back.
pub fn left() {
    looking().refresh += 1;
}

fn looking() -> std::sync::MutexGuard<'static, Looking> {
    LOOKING.lock().unwrap_or_else(|e| e.into_inner())
}

fn refresh_with(ask: impl Fn() -> bool, seals: impl Fn() -> usize, sleep: impl Fn(Duration), changed: impl Fn()) {
    let mine = {
        let mut l = looking();
        l.refresh += 1;
        l.refresh
    };
    for again in 0.. {
        if ask() {
            changed();
        }
        {
            let mut l = looking();
            if l.given.is_some_and(|had| seals() > had) {
                l.given = None;
            }
            if l.given.is_none() || l.refresh != mine {
                return;
            }
        }
        let Some(ms) = support_look_again_ms(again) else {
            // Not paid, or not for a while: coming back to the page asks once more from then on.
            looking().given = None;
            return;
        };
        sleep(Duration::from_millis(ms as u64));
        if looking().refresh != mine {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::support::support_currencies;

    #[test]
    fn money_as_english_writes_it() {
        let of = |code: &str| support_currencies().into_iter().find(|c| c.code == code).unwrap();
        let cases = [("EUR", 1_000, "€10"), ("USD", 1_250, "$12.50"), ("PLN", 4_000, "40 zł"), ("CZK", 100_000, "1,000 Kč"), ("CHF", 500, "CHF 5"), ("JPY", 1_500, "¥1,500"), ("SEK", 5, "0.05 kr")];
        for (code, minor, want) in cases {
            assert_eq!(money(minor, &of(code)), want, "{code} {minor}");
        }
    }

    #[test]
    fn a_payment_confirmed_late_still_gets_its_seal() {
        use std::cell::Cell;
        // (Answers until the seal comes, whether a payment was given, how often it asks.)
        let most = 1 + (0..).map_while(support_look_again_ms).count();
        for (comes_at, given, asks) in [(3, true, 3), (1, true, 1), (usize::MAX, true, most), (3, false, 1)] {
            let (asked, slept) = (Cell::new(0), Cell::new(Duration::ZERO));
            LOOKING.lock().unwrap().given = given.then_some(4);
            refresh_with(
                || { asked.set(asked.get() + 1); true },
                || if asked.get() >= comes_at { 5 } else { 4 },
                |d| slept.set(slept.get() + d),
                || {},
            );
            assert_eq!(asked.get(), asks, "comes at {comes_at}, given {given}");
            assert!(slept.get() <= Duration::from_secs(60) && LOOKING.lock().unwrap().given.is_none());
        }
        // The page left, it stops, and the payment is still looked for once the page is back.
        LOOKING.lock().unwrap().given = Some(4);
        let asked = Cell::new(0);
        refresh_with(|| { asked.set(asked.get() + 1); true }, || 4, |_| left(), || {});
        assert_eq!((asked.get(), LOOKING.lock().unwrap().given), (1, Some(4)));
        LOOKING.lock().unwrap().given = None;
    }

    #[test]
    fn every_currency_offered_has_a_name() {
        for c in support_currencies() {
            assert_ne!(currency_name(&c.code), c.code, "{}", c.code);
        }
    }

    #[test]
    fn a_day_as_english_writes_it() {
        // Use local noon. In UTC+12 through UTC+14, noon UTC is already tomorrow.
        for (noon, expected) in [(1_797_768_000, "December 20"), (1_767_268_800, "January 1")] {
            assert_eq!(day(noon - nori_core::library::local_offset_s(noon)), expected);
        }
    }

    #[test]
    fn region_from_a_locale() {
        for (lang, want) in [("pl_PL.UTF-8", "PL"), ("en_us", "US"), ("de_DE@euro", "DE"), ("C", ""), ("", "")] {
            assert_eq!(region(lang), want, "{lang}");
        }
    }
}
