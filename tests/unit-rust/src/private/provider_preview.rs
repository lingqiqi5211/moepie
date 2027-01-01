use super::{Provider, show};

#[test]
fn preview_keeps_an_unprepared_name_in_one_cell() {
    // Bypass import normalization to test the preview's own output boundary.
    let mut draft = Provider::new("sample");
    draft.name = "  示例\n\tsecond\u{1b}\r  ".into();
    assert_eq!(show(&draft), "示例 second (sample)\nKey\t-\nModels\t\n");
    assert_eq!(draft.name, "  示例\n\tsecond\u{1b}\r  ");
}
