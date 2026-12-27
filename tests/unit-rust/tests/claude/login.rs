use super::accounts::{executable,get,key,put};
use moepie_core::{accounts::claude::{self,Cli},clock::SystemClock,gateway_settings::{GatewaySettings, Inputs},providers::{ProviderFile,ProviderSettings,ProviderStore}};
use moepie_server::{live::Runtime,management::login::LoginState,signin::{Adapter,Scope, SignIns,claude::Login}};
use serde_json::json;
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::net::TcpListener;

#[test]
fn opener() {
    if let Some(text) = std::env::var_os("D1_SYNTHETIC_URL") {
        assert_eq!(claude::browser(std::slice::from_ref(&text)),Some(true));
        assert_eq!(claude::browser(&[text]),Some(false));
    }
}

fn fixture(root:&Path, port:u16,mode:&str) -> (SignIns,Scope) {
    Inputs::initialize(root,GatewaySettings::default()).unwrap();
    let mut p = ProviderSettings::new("claude");
    p.account_only = true;
    p.models.push("test".into());
    p.proxy = Some("direct".into());
    ProviderFile::open(&root.join("v2/providers.json")).unwrap().insert(p).unwrap();
    put(root.join("logins.json"),&json!([]));
    let runtime = Arc::new(Runtime::open(root,Arc::new(SystemClock)).unwrap());
    let opener = executable(root,"opener",&format!(r#"export D1_SYNTHETIC_URL="$1"
exec '{}' --exact login::opener"#,std::env::current_exe().unwrap().display()));
    let script = r#"
[ "$PWD" = "$CLAUDE_CONFIG_DIR" ] || exit 6
[ -z "${CLAUDE_CODE_OAUTH_TOKEN:-}${ANTHROPIC_BASE_URL:-}${ANTHROPIC_API_KEY:-}${HTTPS_PROXY:-}${https_proxy:-}${ALL_PROXY:-}" ] || exit 7
if [ "$*" = 'auth status --json' ]; then
  printf '%s\n' '{"loggedIn":true,"email":"test@example.invalid","orgId":"personal"}'
  exit 0
fi
[ "$*" = 'auth login --claudeai' ] || exit 8
base='https://claude.com/cai/oauth/authorize?state=only-this-attempt&redirect_uri='
case MODE in
  silent) exit 0;;
  printed) printf '%s\n' "${base}https://platform.claude.com/oauth/code/callback" >&2;;
  *) "$BROWSER" "${base}http://localhost:PORT/callback";;
esac
IFS= read -r reply
[ "$reply" = 'sample#only-this-attempt' ] || exit 9
if [ MODE = refused ]; then echo synthetic-sensitive-message >&2; exit 2; fi
printf '%s\n' '{"claudeAiOauth":{"accessToken":"synthetic-a","refreshToken":"synthetic-r","subscriptionType":"pro"}}' > .credentials.json
printf '%s\n' '{"oauthAccount":{"accountUuid":"synthetic-uuid","emailAddress":"test@example.invalid","organizationUuid":"personal"}}' > .claude.json
"#.replace("MODE",mode).replace(":PORT/",&format!(":{port}/"));
    let binary = if mode=="missing" { root.join("missing") } else { executable(root,"fake-claude",&script) };
    let adapter: Arc<dyn Adapter> = Arc::new(Login(Cli {root:root.into(),executable:binary,opener,security:None,loopback:true}));
    (SignIns::new(runtime,[("claude".to_owned(),adapter)].into()),Scope { session:"test".into(),target:key("") })
}

#[tokio::test]
async fn browser_and_printed_code_are_single_use_and_never_fetched() {
    for mode in ["opened","printed","refused"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let tmp = tempfile::tempdir().unwrap(); let root = tmp.path();
        let (host,scope) = fixture(root,port,mode);
        let start = host.add(scope.clone(),None).await.unwrap();
        let id = &start.login_id;
        assert!(start.paste_callback);
        assert_eq!(start.callback_port,(mode!="printed").then_some(port));
        assert!(host.submit(&scope,id,"sample#wrong").is_err());
        let input = if mode == "printed" { "sample#only-this-attempt".to_owned() } else { format!("http://localhost:{port}/callback?code=sample&state=only-this-attempt") };
        host.submit(&scope,id,&input).unwrap();
        assert!(host.submit(&scope,id,&input).is_err());
        tokio::time::timeout(Duration::from_secs(10),host.wait_done(&scope,id)).await.unwrap().unwrap();
        let done = host.status(&scope,id).unwrap();
        assert!(done.sign_in_url.is_none());
        let rows = get(root.join("logins.json"));
        if mode == "refused" {
            assert!(matches!(done.state,LoginState::Failed));
            assert!(!done.failure.unwrap().contains("synthetic"));
            assert_eq!(rows,json!([]));
        } else {
            assert!(matches!(done.state,LoginState::Connected));
            assert_eq!(rows[0]["id"],done.account_id);
            assert_eq!(rows[0]["user"],"test@example.invalid");
            assert_eq!(rows[0]["auth"]["claudeAiOauth"]["refreshToken"],"synthetic-r");
        }
        assert!(tokio::time::timeout(Duration::from_millis(20),listener.accept()).await.is_err());
        host.shutdown().await;
        assert_eq!(fs::read_dir(root.join("claude-accounts")).unwrap().count(),0);
    }
}

#[tokio::test]
async fn cancel_missing_and_no_link_never_commit() {
    for mode in ["missing","silent","cancel","expire"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tmp = tempfile::tempdir().unwrap(); let root = tmp.path();
        let (host,scope) = fixture(root,listener.local_addr().unwrap().port(),mode);
        let result = host.add(scope.clone(),None).await;
        if matches!(mode,"missing"|"silent") { assert!(result.is_err()); } else {
            let id = result.unwrap().login_id;
            if mode == "expire" {
                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(601)).await;
                assert!(matches!(host.status(&scope,&id).unwrap().state,LoginState::Expired));
                tokio::time::resume();
            } else { assert!(matches!(host.cancel(&scope,&id).unwrap().state,LoginState::Canceled)); }
            assert!(host.submit(&scope,&id,"sample#only-this-attempt").is_err());
            host.wait_done(&scope,&id).await.unwrap();
        }
        host.shutdown().await;
        assert_eq!(get(root.join("logins.json")),json!([]));
        assert_eq!(fs::read_dir(root.join("claude-accounts")).unwrap().count(),0);
    }
}
