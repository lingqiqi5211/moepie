use super::*;

#[test]
fn neither_unc_spelling_is_local() {
    // Path classification only. No handles or connections are opened.
    for path in [
        r"\\host.invalid\share\data",
        r"\\?\UNC\host.invalid\share\data",
    ] {
        assert!(!local(Path::new(path)).unwrap());
    }
}

#[test]
fn volume_capability_errors_are_distinct_from_permission_or_io_failures() {
    for code in [1, 50] {
        assert!(unsupported(&io::Error::from_raw_os_error(code)));
    }
    for code in [5, 23, 32, 33, 87] {
        assert!(!unsupported(&io::Error::from_raw_os_error(code)));
    }
}
