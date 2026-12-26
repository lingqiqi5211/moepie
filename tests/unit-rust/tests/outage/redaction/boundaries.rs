//! Path, credential and punctuation boundaries in upstream diagnostics.
use super::keep;

pub(super) const CASES: &[(&str, &str)] = &[
    (
        "post https://hooks.example.com/v1/AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcd failed",
        "post https://hooks.example.com/v1/[redacted] failed",
    ),
    (
        "https://hooks.example.com/v1/YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY=/run",
        "https://hooks.example.com/v1/[redacted]/run",
    ),
    (
        "org/a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2",
        "org/[redacted]",
    ),
    (
        "org/ABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGHIJKLMN",
        "org/[redacted]",
    ),
    (
        "route v1beta/models/0123456789abcdef0123456789abcdef01234567",
        "route v1beta/models/[redacted]",
    ),
    (
        "org/abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuv",
        "org/[redacted]",
    ),
    (
        "dir/abcdefabcdefabcdefabcdefabcdefabcdefabcd",
        "dir/[redacted]",
    ),
    (
        "0123456789abcdef0123456789abcdef01234567/org",
        "[redacted]/org",
    ),
    ("abcdEfghijklmnop=qrstuvwxyz1234567890ABCDE", "[redacted]"),
    keep("org/0123456789abcdef0123456789abcdef0123456"),
    keep("org/abcdefghijklmnopqrstuvwxyzabcdefghijklmn"),
    ("读取C:/Users/alice/secrets.json失败", "读取[redacted]"),
    (
        r#"open "C:\Users\Alice Smith\private.txt" failed"#,
        r#"open "[redacted]" failed"#,
    ),
    (
        r#"{"err":"open \"D:\\Users\\Alice Smith\\private.txt\" failed"}"#,
        r#"Internal Server Error: {"err":"open \"[redacted]\" failed"}"#,
    ),
    (
        r#"open ""C:/Users/alice/file failed"#,
        r#"open ""[redacted] failed"#,
    ),
    (
        r#"{"err":"open \"\"C:/Users/alice/file failed"}"#,
        r#"Internal Server Error: {"err":"open \"\"[redacted] failed"}"#,
    ),
    ("open [C:/Users/alice/secret.json]", "open [[redacted]]"),
    (
        "open file:///C:/Users/alice/.ssh/id_rsa",
        "open file:///[redacted]",
    ),
    (r"a;C:\Users\alice\secret.json", "a;[redacted]"),
    (r"读取\\server\share\secret.json", "读取[redacted]"),
    (r"open [\\server\share\file]", "open [[redacted]]"),
    (r"open C:\ failed", "open [redacted] failed"),
    keep("open AC:/Users/alice/file failed"),
    keep(r"escape with \\ here"),
    keep(r"escape with \\\\, here"),
    keep("open ABC:/dir/file"),
    ("x1C:/Users/me/file", "x1[redacted]"),
    ("a;/home/someone/file", "a;[redacted]"),
    ("open [/home/someone/file]", "open [[redacted]]"),
    ("/api/v2/a;~/alice/file", "/api/v2/a;[redacted]"),
    ("/api/v2/a[/home/someone/file]", "/api/v2/a[[redacted]]"),
    (
        r"open 'D:\Alice Smith\file' failed",
        "open '[redacted]' failed",
    ),
    (r"open D:\Alice\file failed", "open [redacted] failed"),
    (r"read \\share\file failed", "read [redacted] failed"),
    (
        r#"{"err":"plain \\ here"}"#,
        r#"Internal Server Error: {"err":"plain \\ here"}"#,
    ),
    (
        "read \"C:/a/file failed\nnext\"",
        "read \"[redacted] failed next\"",
    ),
    ("org/key=a,b", "org/key=[redacted],b"),
    ("open \"C:/x/John Doe\" now", "open \"[redacted]\" now"),
    (
        "/api/v1/models;/Users/bob/secret.txt",
        "/api/v1/models;[redacted]",
    ),
    ("org/key:one,two", "org/key:[redacted]"),
    ("/api/v1/models,/var/secret", "/api/v1/models,[redacted]"),
    (
        "https://example.invalid/AbX/AbWkZ70n37DPLBifTN/QrhU8StBYq6WIQyVdl7890==/send",
        "https://example.invalid/AbX/[redacted]/send",
    ),
    (
        "https://example.invalid/longroute/AbWkZ70n37DPLBifTN/QrhU8StBYq6WIQyVdl7890=/send",
        "https://example.invalid/longroute/[redacted]/send",
    ),
    (r#"{"err":"\\"}"#, r#"Internal Server Error: {"err":"\\"}"#),
    (
        "/api/v1/models,C:/Users/bob/secret.json",
        "/api/v1/models,[redacted]",
    ),
    (
        "(/api/v1/models)(/Users/bob/secret.json)",
        "(/api/v1/models)([redacted])",
    ),
    (r"/v1/models;\\server\share\file", "/v1/models;[redacted]"),
    (
        "/api/v1/models,/home/test/private",
        "/api/v1/models,[redacted]",
    ),
    (
        "route v1beta/models//Users/alice/secret.txt",
        "route v1beta/models/[redacted]",
    ),
    (
        "https://example.invalid/v1//Users/alice/secret.txt",
        "https://example.invalid/v1/[redacted]",
    ),
    ("读取~/alice/private.txt", "读取[redacted]"),
    (
        r#"{"err":"unknown key: \"store\""}"#,
        r#"Internal Server Error: {"err":"unknown key: \"store\""}"#,
    ),
    (
        "https://example.invalid/v1/AbWkZ70n37DPLBifTN/QrhU8StBYq6WIQyVdl7890=/send",
        "https://example.invalid/v1/[redacted]/send",
    ),
    (
        "https://example.invalid/v1/AbWkZ70n37DPLBifTN/QrhU8StBYq6WIQyVdl7890=失败",
        "https://example.invalid/v1/[redacted]失败",
    ),
    keep("https://example.invalid/longname/subsection=done"),
    keep("https://example.invalid/v1/RateLimits/guide/index.html"),
    (r"x\\server\file", "x[redacted]"),
    keep("token is REVOKED"),
    keep("Your API key is not valid"),
    keep("access token is revoked"),
    keep("API key is disabled."),
    keep("token is required"),
    keep("API key is unavailable"),
    keep("key is inactive"),
    keep("API key is valid"),
    keep("key is rejected"),
    keep("token is malformed"),
    keep("token is unauthorized"),
    keep("key is incorrect"),
    keep("key is blocked"),
    keep("token is no longer valid"),
    keep("token is already expired"),
    ("key is correcthorse", "key is [redacted]"),
    ("token is revoked=", "token is [redacted]"),
    ("org/key=,visible", "org/key=,visible"),
    (
        "org/key=a,b,org/key=c,d",
        "org/key=[redacted],b,org/key=[redacted],d",
    ),
    ("token is revoked123", "token is [redacted]"),
    ("token is not+valid", "token is [redacted]"),
    (r#"Bearer "x""#, r#"Bearer "[redacted]""#),
    ("Bearer 'fakepass' now", "Bearer '[redacted]' now"),
    (
        r#"{"err":"Bearer \"fakepass\""}"#,
        r#"Internal Server Error: {"err":"Bearer \"[redacted]\""}"#,
    ),
];
