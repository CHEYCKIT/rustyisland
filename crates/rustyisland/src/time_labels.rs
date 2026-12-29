//! Localized compact labels shared by the notification, clipboard, timer and calendar views.
use island_core::i18n::{Arg, Catalog};
use island_core::notifications::{RelativeAge, relative_age};

pub(crate) fn ago(catalog: &Catalog, now: u64, at: u64) -> String {
    match relative_age(now, at) {
        RelativeAge::Now => catalog.tr("now").to_owned(),
        RelativeAge::Minutes(n) => catalog.tr_args("{} min", &[Arg::Pos(&n.to_string())]).into_owned(),
        RelativeAge::Hours(n) => catalog.tr_args("{} h", &[Arg::Pos(&n.to_string())]).into_owned(),
        RelativeAge::Yesterday => catalog.tr("yesterday").to_owned(),
        RelativeAge::Days(n) => catalog.tr_args("{} d", &[Arg::Pos(&n.to_string())]).into_owned(),
    }
}

pub(crate) fn preset(catalog: &Catalog, seconds: u64) -> String {
    catalog.tr_args("{}m", &[Arg::Pos(&(seconds / 60).to_string())]).into_owned()
}

pub(crate) fn upcoming(catalog: &Catalog, in_progress: bool, minutes_until: i32) -> String {
    if in_progress {
        catalog.tr("now").to_owned()
    } else if minutes_until >= 60 {
        catalog.tr_args("in {}h", &[Arg::Pos(&(minutes_until / 60).to_string())]).into_owned()
    } else {
        catalog.tr_args("in {}m", &[Arg::Pos(&minutes_until.to_string())]).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use island_core::i18n::builtin_for;

    #[test]
    fn korean_relative_time_and_calendar_use_active_catalog() {
        let ko = builtin_for("ko-KR").unwrap();
        assert_eq!(ago(&ko, 44, 0), "지금");
        assert_eq!(ago(&ko, 100, 0), "2분 전");
        assert_eq!(ago(&ko, 7200, 0), "2시간 전");
        assert_eq!(ago(&ko, 86400, 0), "어제");
        assert_eq!(ago(&ko, 172800, 0), "2일 전");
        assert_eq!(upcoming(&ko, true, -5), "지금");
        assert_eq!(upcoming(&ko, false, 59), "59분 후");
        assert_eq!(upcoming(&ko, false, 60), "1시간 후");
        assert_eq!(preset(&ko, 1500), "25분");
        assert_eq!(preset(&ko, 5400), "90분");
    }

    #[test]
    fn english_fallback_and_user_override_keep_existing_semantics() {
        let en = Catalog::default();
        for (now, at) in [(0, 1), (44, 0), (100, 0), (3600, 0), (86400, 0), (172800, 0)] {
            assert_eq!(ago(&en, now, at), island_core::notifications::ago(now, at));
        }
        assert_eq!(preset(&en, 1500), "25m");
        assert_eq!(upcoming(&en, false, 59), "in 59m");
        assert_eq!(upcoming(&en, false, 60), "in 1h");
        assert_eq!(upcoming(&en, true, -5), "now");
        let mut ko = builtin_for("ko").unwrap();
        ko.merge(Catalog::from_toml(r#""{}m" = "약 {}분""#).unwrap());
        assert_eq!(preset(&ko, 300), "약 5분");
    }
}
