#[path = "../Larp/larp-118-port/crates/larp-game/src/settings.rs"]
mod settings;

fn main() {
    for s in settings::SETTINGS {
        let group = match s.page {
            settings::Page::Picture => "picture",
            settings::Page::Untested => "untested",
        };
        let values = s.choices.iter().map(|c| c.text).collect::<Vec<_>>().join(",");
        println!("{group}\t{}\t{}\t{}\t{values}\t{}", s.key, s.label, s.about,
                 s.env.unwrap_or(""));
    }
    #[cfg(setting_aliases)]
    for &(old, current) in settings::RENAMED_KEYS {
        println!("alias\t{old}\t{current}");
    }
}

