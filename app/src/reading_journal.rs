//! Private, offline reading accounting. Timing comes only from the foreground
//! monotonic clock. Calendar time labels local days, never determines duration.
use crate::store::Progress;
use chrono::{Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    time::{Duration, Instant},
};

const MAX_HISTORY: usize = 200;
const MAX_PAGE: i32 = 10000;
const GAP: Duration = Duration::from_secs(2);

#[derive(Default, Clone, Serialize, Deserialize)]
struct Day {
    pages: u64,
    chapters: u64,
    active_ms: u64,
    seen: BTreeMap<String, Vec<(u16, u16)>>,
    completed: BTreeSet<String>,
}
impl Day {
    fn page(&mut self, chapter: &str, page: u16) {
        // Runs usually collapse a whole chapter into one pair; reopening or moving
        // back does not inflate the day's counter, including after process restart.
        let runs = self.seen.entry(chapter.to_owned()).or_default();
        let i = runs.partition_point(|&(_, end)| end < page);
        if runs.get(i).is_some_and(|&(start, _)| start <= page) {
            return;
        }
        let prev = i > 0 && runs[i - 1].1.checked_add(1) == Some(page);
        let next = runs
            .get(i)
            .is_some_and(|&(start, _)| page.checked_add(1) == Some(start));
        match (prev, next) {
            (true, true) => {
                let end = runs.remove(i).1;
                runs[i - 1].1 = end
            }
            (true, false) => runs[i - 1].1 = page,
            (false, true) => runs[i].0 = page,
            (false, false) => runs.insert(i, (page, page)),
        };
        self.pages = self.pages.saturating_add(1);
    }
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadingJournal {
    days: BTreeMap<NaiveDate, Day>,
    history: Vec<Progress>,
    history_initialized: bool,
}
fn local_day(ms: i64) -> Option<NaiveDate> {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.date_naive())
}
fn suitable_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
}
impl ReadingJournal {
    /// Migrate old progress-derived history just once. Clearing history cannot erase
    /// resume positions and they cannot resurrect the cleared list on restart.
    pub fn seed_history(&mut self, legacy: &HashMap<String, Progress>) {
        if self.history_initialized {
            return;
        }
        self.history_initialized = true;
        let mut rows: Vec<_> = legacy
            .values()
            .filter(|p| {
                suitable_id(&p.manga.id)
                    && suitable_id(&p.chapter_id)
                    && (0..MAX_PAGE).contains(&p.page)
            })
            .collect();
        rows.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.manga.id.cmp(&b.manga.id))
        });
        self.history = rows.into_iter().take(MAX_HISTORY).cloned().collect();
    }
    pub fn history(&self) -> &[Progress] {
        &self.history
    }
    pub fn clear_history(&mut self) {
        self.history.clear();
        self.history_initialized = true;
    }
    fn position(&mut self, p: &Progress) {
        if !suitable_id(&p.manga.id)
            || !suitable_id(&p.chapter_id)
            || !(0..MAX_PAGE).contains(&p.page)
        {
            return;
        }
        self.history_initialized = true;
        if let Some(i) = self
            .history
            .iter()
            .position(|old| old.manga.id == p.manga.id)
        {
            self.history.remove(i);
        }
        self.history.insert(0, p.clone());
        self.history.truncate(MAX_HISTORY);
    }
    /// Today plus a rolling local-calendar week, including empty days and DST transitions.
    pub fn summary(&self, wall: i64) -> String {
        let Some(today) = local_day(wall) else {
            return "Статистика недоступна для этой даты".into();
        };
        let mut last7 = Vec::new();
        let mut d = Some(today);
        for _ in 0..7 {
            let Some(day) = d else { break };
            let x = self.days.get(&day);
            last7.push(format!(
                "{}: {} стр., {} гл., {} мин {} сек.",
                day.format("%d.%m"),
                x.map_or(0, |v| v.pages),
                x.map_or(0, |v| v.chapters),
                x.map_or(0, |v| v.active_ms) / 60000,
                x.map_or(0, |v| v.active_ms) / 1000 % 60
            ));
            d = day.pred_opt();
        }
        last7.reverse();
        format!("За последние 7 дней\n{}", last7.join("\n"))
    }
    /// Столбики недели для графика: (подпись дня, страницы, минуты),
    /// от старого дня к сегодняшнему, пустые дни включены.
    pub fn week_bars(&self, wall: i64) -> Vec<(String, u64, u64)> {
        let Some(today) = local_day(wall) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut d = Some(today);
        for _ in 0..7 {
            let Some(day) = d else { break };
            let x = self.days.get(&day);
            out.push((
                day.format("%d.%m").to_string(),
                x.map_or(0, |v| v.pages),
                x.map_or(0, |v| v.active_ms) / 60000,
            ));
            d = day.pred_opt();
        }
        out.reverse();
        out
    }

    /// Серия дней подряд с чтением (сегодня без чтения серию не рвёт).
    pub fn streak_days(&self, wall: i64) -> u64 {
        let Some(today) = local_day(wall) else {
            return 0;
        };
        let mut streak = 0u64;
        let mut d = Some(today);
        let mut first = true;
        while let Some(day) = d {
            let active = self
                .days
                .get(&day)
                .is_some_and(|v| v.pages > 0 || v.active_ms > 0);
            if active {
                streak += 1;
            } else if !first {
                break;
            }
            first = false;
            d = day.pred_opt();
        }
        streak
    }

    fn add_time(&mut self, day: NaiveDate, ms: u64) {
        if ms > 0 {
            let x = self.days.entry(day).or_default();
            x.active_ms = x.active_ms.saturating_add(ms);
        }
    }
}
#[derive(Default)]
pub struct ReadingSession {
    private: bool,
    anchor: Option<(Instant, i64)>,
    rem_ns: u32,
    last_page: Option<(String, u16)>,
}
impl ReadingSession {
    pub fn begin(&mut self, private: bool) {
        *self = Self {
            private,
            ..Self::default()
        };
    }
    pub fn suspend(&mut self) {
        self.anchor = None;
        self.rem_ns = 0;
    }
    pub fn private_if(&mut self, private_now: bool) {
        if private_now {
            self.private = true;
            self.suspend();
            self.last_page = None;
        }
    }
    pub fn is_private(&self) -> bool {
        self.private
    }
    pub fn position(&mut self, j: &mut ReadingJournal, p: &Progress, priv_now: bool) {
        self.private_if(priv_now);
        if !self.private {
            j.position(p)
        }
    }
    pub fn page(
        &mut self,
        j: &mut ReadingJournal,
        chapter: &str,
        page: i32,
        wall: i64,
        priv_now: bool,
    ) {
        self.private_if(priv_now);
        if self.private || !(0..MAX_PAGE).contains(&page) || !suitable_id(chapter) {
            return;
        }
        let Some(day) = local_day(wall) else { return };
        let p = page as u16;
        if self
            .last_page
            .as_ref()
            .is_some_and(|(ch, idx)| ch == chapter && *idx == p)
        {
            return;
        }
        j.days.entry(day).or_default().page(chapter, p);
        self.last_page = Some((chapter.into(), p));
    }
    pub fn completed(&mut self, j: &mut ReadingJournal, chapter: &str, wall: i64, priv_now: bool) {
        self.private_if(priv_now);
        if self.private || !suitable_id(chapter) {
            return;
        }
        if let Some(date) = local_day(wall) {
            let day = j.days.entry(date).or_default();
            if day.completed.insert(chapter.to_owned()) {
                day.chapters = day.chapters.saturating_add(1);
            }
        }
    }
    pub fn tick(&mut self, j: &mut ReadingJournal, now: Instant, wall: i64, priv_now: bool) -> u64 {
        self.tick_with(j, now, wall, priv_now, local_day)
    }
    fn tick_with(
        &mut self,
        j: &mut ReadingJournal,
        now: Instant,
        wall: i64,
        priv_now: bool,
        day_of: impl Fn(i64) -> Option<NaiveDate>,
    ) -> u64 {
        self.private_if(priv_now);
        if self.private {
            return 0;
        }
        let Some((start, start_wall)) = self.anchor.replace((now, wall)) else {
            return 0;
        };
        let Some(elapsed) = now.checked_duration_since(start) else {
            self.rem_ns = 0;
            return 0;
        };
        // Missing lifecycle notification, suspend/resume, stalled renderer, or a wall
        // clock change: drop the uncertain interval instead of inventing reading time.
        let Some(wall_delta) = wall.checked_sub(start_wall) else {
            self.rem_ns = 0;
            return 0;
        };
        if elapsed > GAP
            || wall_delta < 0
            || (wall_delta as u64).abs_diff(elapsed.as_millis() as u64) > 1500
        {
            self.rem_ns = 0;
            return 0;
        }
        let (Some(a), Some(b)) = (day_of(start_wall), day_of(wall)) else {
            self.rem_ns = 0;
            return 0;
        };
        let ns = (elapsed.as_nanos() as u64) + u64::from(self.rem_ns);
        let ms = ns / 1_000_000;
        self.rem_ns = (ns % 1_000_000) as u32;
        if a == b {
            j.add_time(b, ms)
        } else if a.succ_opt() == Some(b) && wall_delta > 0 {
            // Find the actual midnight instead of assuming 24-hour days/time zones.
            let (mut lo, mut hi) = (start_wall, wall);
            while hi - lo > 1 {
                let m = lo + (hi - lo) / 2;
                if day_of(m) == Some(a) {
                    lo = m
                } else {
                    hi = m
                }
            }
            let before = ms * (hi - start_wall) as u64 / wall_delta as u64;
            j.add_time(a, before);
            j.add_time(b, ms - before);
        } else {
            self.rem_ns = 0;
            return 0;
        }
        ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    fn utc(ms: i64) -> Option<NaiveDate> {
        Utc.timestamp_millis_opt(ms)
            .single()
            .map(|t| t.date_naive())
    }
    fn row(id: &str, page: i32) -> Progress {
        Progress {
            manga: crate::api::Manga {
                id: id.into(),
                title: id.into(),
                ..Default::default()
            },
            chapter_id: format!("chapter-{id}"),
            page,
            pages: 20,
            updated_at: page as i64,
            ..Default::default()
        }
    }
    #[test]
    fn page_union_handles_reopen_restart_different_chapters_and_nonsequential_reads() {
        let mut j = ReadingJournal::default();
        let mut s = ReadingSession::default();
        for p in [2, 0, 1, 1, 4, 3, 2] {
            s.page(&mut j, "ch1", p, 12345, false)
        }
        s.begin(false);
        s.page(&mut j, "ch1", 4, 12345, false);
        s.page(&mut j, "ch2", 4, 12345, false);
        let json = serde_json::to_string(&j).unwrap();
        let mut j: ReadingJournal = serde_json::from_str(&json).unwrap();
        s.begin(false);
        s.page(&mut j, "ch2", 4, 12345, false);
        let d = j.days.values().next().unwrap();
        assert_eq!(d.pages, 6);
        assert_eq!(d.seen["ch1"], [(0, 4)]);
        s.completed(&mut j, "ch", 12345, false);
        s.completed(&mut j, "ch", 12345, false);
        assert_eq!(j.days.values().next().unwrap().chapters, 1);
    }
    #[test]
    fn no_count_during_incognito_even_after_switch_off_until_new_session() {
        let mut j = ReadingJournal::default();
        let mut s = ReadingSession::default();
        let n = Instant::now();
        s.begin(true);
        s.page(&mut j, "private", 1, 1000, false);
        s.position(&mut j, &row("private", 1), false);
        s.completed(&mut j, "private", 1000, false);
        assert_eq!(s.tick(&mut j, n, 1, false), 0);
        assert_eq!(s.tick(&mut j, n + Duration::from_secs(1), 1001, false), 0);
        assert!(j.history().is_empty() && j.days.is_empty());
        s.begin(false);
        s.position(&mut j, &row("ordinary", 2), false);
        s.page(&mut j, "ordinary-ch", 1, 1000, false);
        s.private_if(true);
        s.page(&mut j, "private", 1, 1500, false);
        assert!(s.is_private());
        assert!(!serde_json::to_string(&j).unwrap().contains("private"));
        assert_eq!(j.history().len(), 1);
    }
    #[test]
    fn foreground_monotonic_only_no_gap_or_wall_clock_jumps() {
        let mut j = ReadingJournal::default();
        let mut s = ReadingSession::default();
        let n = Instant::now();
        let tick = |j: &mut ReadingJournal, s: &mut ReadingSession, t: u64, w: i64| {
            s.tick_with(j, n + Duration::from_millis(t), w, false, utc)
        };
        assert_eq!(tick(&mut j, &mut s, 0, 1000), 0);
        assert_eq!(tick(&mut j, &mut s, 400, 1400), 400);
        s.suspend();
        assert_eq!(tick(&mut j, &mut s, 100000, 101000), 0);
        assert_eq!(tick(&mut j, &mut s, 100500, 101500), 500);
        assert_eq!(tick(&mut j, &mut s, 110500, 111500), 0);
        assert_eq!(tick(&mut j, &mut s, 110600, 500), 0);
        assert_eq!(j.days.values().map(|d| d.active_ms).sum::<u64>(), 900);
    }
    #[test]
    fn local_midnight_splits_short_interval_without_24h_assumption() {
        let boundary = Utc
            .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
            .unwrap()
            .timestamp_millis();
        let day1 = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        let day2 = day1.succ_opt().unwrap();
        let local = |ms| Some(if ms < boundary { day1 } else { day2 });
        let n = Instant::now();
        let mut s = ReadingSession::default();
        let mut j = ReadingJournal::default();
        assert_eq!(s.tick_with(&mut j, n, boundary - 700, false, local), 0);
        assert_eq!(
            s.tick_with(
                &mut j,
                n + Duration::from_millis(1000),
                boundary + 300,
                false,
                local
            ),
            1000
        );
        assert_eq!(j.days[&day1].active_ms, 700);
        assert_eq!(j.days[&day2].active_ms, 300);
    }
    #[test]
    fn restoring_and_clearing_history_never_revives_old_resume_records() {
        let mut j = ReadingJournal::default();
        let seed: HashMap<_, _> = (0..205)
            .map(|i| (format!("b{i}"), row(&format!("b{i}"), i)))
            .collect();
        j.seed_history(&seed);
        assert_eq!(j.history.len(), 200);
        let mut s = ReadingSession::default();
        s.position(&mut j, &row("b1", 7), false);
        s.position(&mut j, &row("b1", 8), false);
        assert_eq!(j.history.len(), 200);
        assert_eq!(j.history[0].page, 8);
        assert_eq!(j.history.iter().filter(|p| p.manga.id == "b1").count(), 1);
        j.clear_history();
        let mut persisted: ReadingJournal =
            serde_json::from_str(&serde_json::to_string(&j).unwrap()).unwrap();
        persisted.seed_history(&seed);
        assert!(persisted.history.is_empty());
        assert_eq!(seed.len(), 205);
    }
    #[test]
    fn fractional_ticks_not_rounded_away() {
        let n = Instant::now();
        let mut s = ReadingSession::default();
        let mut j = ReadingJournal::default();
        let mut sum = 0;
        for i in 0..=30 {
            sum += s.tick_with(
                &mut j,
                n + Duration::from_micros(1100 * i),
                1000 + (1100 * i / 1000) as i64,
                false,
                utc,
            )
        }
        assert_eq!(sum, 33);
    }
    #[test]
    fn held_page_does_not_count_twice_at_midnight() {
        let mut j = ReadingJournal::default();
        let mut s = ReadingSession::default();
        let day_1 = 1_000_i64;
        let day_2 = day_1 + 2 * 86_400_000;
        s.page(&mut j, "ch", 2, day_1, false);
        s.page(&mut j, "ch", 2, day_2, false);
        assert_eq!(j.days.values().map(|d| d.pages).sum::<u64>(), 1);
        s.page(&mut j, "ch", 3, day_2, false);
        assert_eq!(j.days.values().map(|d| d.pages).sum::<u64>(), 2);
    }
    #[test]
    fn week_bars_and_streak() {
        let mut j = ReadingJournal::default();
        let mut sess = ReadingSession::default();
        // Полдень сегодня: минус сутки гарантированно вчерашний день.
        let today = Local::now().date_naive();
        let now = Local
            .from_local_datetime(&today.and_hms_opt(12, 0, 0).unwrap())
            .single()
            .unwrap()
            .timestamp_millis();
        sess.page(&mut j, "ch", 1, now, false);
        sess.page(&mut j, "ch", 2, now - 86_400_000, false);
        let bars = j.week_bars(now);
        assert_eq!(bars.len(), 7);
        assert_eq!(bars[6].1, 1);
        assert_eq!(bars[5].1, 1);
        assert_eq!(bars[0].1, 0);
        assert_eq!(j.streak_days(now), 2);
        assert_eq!(ReadingJournal::default().streak_days(now), 0);
    }
}
