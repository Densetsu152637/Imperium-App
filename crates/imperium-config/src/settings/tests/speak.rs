use crate::{Config, Layer, SETTINGS, Settings};

fn defaults() -> Settings {
    Config::from_layers([Layer::defaults()]).settings().unwrap()
}

#[test]
fn speech_rate_outside_the_range_is_rejected() {
    for (rate, fine) in [(0.4, false), (0.5, true), (2.0, true), (2.1, false)] {
        let mut settings = defaults();
        settings.voice.speak.rate = rate;
        assert_eq!(settings.validate().is_ok(), fine, "rate {rate}");
    }
}

#[test]
fn auto_read_is_off_and_its_help_warns_of_screen_readers() {
    assert!(!defaults().voice.speak.auto_read);
    let row = SETTINGS
        .iter()
        .find(|row| row.key == "voice.speak.auto_read");
    assert!(row.is_some_and(
        |row| row.description.contains("screen reader") && row.description.contains("twice")
    ));
}
