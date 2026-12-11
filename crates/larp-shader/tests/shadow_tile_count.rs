//! The replacements of the two programs that sort the screen's tiles into the sun
//! shadow lists: `eae3498e6553afa8` counts the tiles of each class, `b8f3f7979d6bbc50`
//! writes them into the room that was counted. A tile classified differently by the two
//! lands outside its list.

const COUNT: &str = include_str!("../../../shaders/replace/eae3498e6553afa8.compute.hlsl");
const WRITE: &str = include_str!("../../../shaders/replace/b8f3f7979d6bbc50.compute.hlsl");

/// The code from `uint mask` to the end of the class selection, without comments and
/// indentation.
fn classes(source: &str) -> Vec<&str> {
    let lines: Vec<&str> = source
        .lines()
        .map(|l| l.split("//").next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with("uint mask = 0u;"))
        .expect("the class selection");
    let mut depth = 0i32;
    let mut end = start;
    for (i, l) in lines.iter().enumerate().skip(start + 1) {
        depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
        if depth == 0 && *l == "}" {
            end = i;
            break;
        }
    }
    assert!(end > start, "the class selection does not close");
    lines[start..=end].to_vec()
}

#[test]
fn the_count_and_the_writer_classify_alike() {
    assert_eq!(classes(COUNT), classes(WRITE));
}

#[test]
fn the_count_depends_on_no_wave_size() {
    let code: String = COUNT
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains("Wave"),
        "a wave operation or WaveSize in the count"
    );
}
