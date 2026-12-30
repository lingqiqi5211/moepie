use super::{Ready, Runtime};
use moepie_core::{
    accounts::{
        antigravity::{
            self,
            models::{self, Experience},
            quota::{self, Window},
        },
        gemini,
    },
    catalog::Model,
    clock::Timestamp,
    logins::Error,
};
use moepie_gateway::code_assist;
use moepie_protocol::{
    Protocol,
    vendor::{self, ANTIGRAVITY_CODE_ASSIST_BASE as DAILY, CODE_ASSIST_BASE as PROD},
};
use reqwest::{Method, Request, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

#[derive(Default)]
pub(super) struct Project {
    pub id: String,
    pub plan: String,
    tier: Option<String>,
    paid: Option<String>,
}

pub(super) struct Info {
    pub project: Project,
    pub experiences: Vec<Experience>,
    pub models: Vec<Model>,
    pub wires: BTreeMap<String, String>,
    pub windows: Vec<Window>,
    pub observed_at: Timestamp,
}

struct Session<'a> {
    rt: &'a Runtime,
    ready: &'a Ready,
    agy: bool,
}

impl Session<'_> {
    async fn send(&self, url: &str, body: Option<Value>) -> Result<Vec<u8>, Error> {
        let mut url = Url::parse(url).expect("fixed Code Assist endpoint");
        if let Some(loopback) = self.rt.google_fixture {
            loopback.apply(&mut url);
        }
        let mut request = Request::new(
            if body.is_some() {
                Method::POST
            } else {
                Method::GET
            },
            url,
        );
        let headers = request.headers_mut();
        let mut authorization: reqwest::header::HeaderValue =
            format!("Bearer {}", self.ready.token.access)
                .parse()
                .map_err(|_| Error::Refused)?;
        authorization.set_sensitive(true);
        headers.insert("authorization", authorization);
        let agent = &self.ready.row.login.agent;
        headers.insert(
            "user-agent",
            code_assist::user_agent(agent, "")
                .parse()
                .map_err(|_| Error::Network)?,
        );
        if let Some(body) = body {
            headers.insert("content-type", "application/json".parse().unwrap());
            *request.body_mut() = Some(
                serde_json::to_vec(&body)
                    .map_err(|_| Error::Network)?
                    .into(),
            );
        }
        let (status, data) = self.ready.network.send_bounded(request, 4 << 20).await?;
        match status {
            200 => Ok(data),
            401 | 403 => Err(Error::Refused),
            _ => Err(Error::Network),
        }
    }

    async fn assist<T: serde::de::DeserializeOwned>(
        &self,
        base: &str,
        method: &str,
        body: Value,
    ) -> Result<T, Error> {
        let data = self
            .send(&format!("{base}/v1internal:{method}"), Some(body))
            .await?;
        serde_json::from_slice(&data).map_err(|_| Error::Network)
    }

    async fn project(&self) -> Result<Project, Error> {
        let wanted = self.ready.project.as_str();
        let mut metadata = if self.agy {
            json!({"ideType":"ANTIGRAVITY"})
        } else {
            json!({"ideType":"IDE_UNSPECIFIED", "platform":"PLATFORM_UNSPECIFIED", "pluginType":"GEMINI"})
        };
        let mut body = json!({});
        if !self.agy && !wanted.is_empty() {
            metadata["duetProject"] = json!(wanted);
            body["cloudaicompanionProject"] = json!(wanted);
        }
        body["metadata"] = metadata.clone();
        let result: Result<Load, _> = self.assist(PROD, "loadCodeAssist", body).await;
        let load = match result {
            Ok(load) => load,
            Err(_) if self.agy && !wanted.is_empty() => {
                return Ok(Project {
                    id: wanted.into(),
                    ..Project::default()
                });
            }
            Err(err) => return Err(err),
        };
        let plan = load
            .paid_tier
            .as_ref()
            .filter(|t| !t.name.is_empty())
            .or(load.current_tier.as_ref());
        let mut project = Project {
            id: if self.agy && !wanted.is_empty() {
                wanted.into()
            } else {
                project_id(&load.cloudaicompanion_project)?
            },
            plan: plan.map_or_else(String::new, Tier::label),
            tier: load.current_tier.as_ref().and_then(Tier::id),
            paid: load.paid_tier.as_ref().and_then(Tier::id),
        };
        if !project.id.is_empty() {
            return Ok(project);
        }
        if !self.agy && load.current_tier.is_some() {
            if wanted.is_empty() {
                return Err(Error::Missing);
            }
            project.id = wanted.into();
            return Ok(project);
        }
        let mut tier = load
            .allowed_tiers
            .iter()
            .find(|t| t.is_default)
            .or(load.allowed_tiers.first())
            .cloned()
            .unwrap_or_else(|| Tier {
                id: "legacy-tier".into(),
                user_defined_cloudaicompanion_project: true,
                ..Tier::default()
            });
        let (base, body) = if self.agy {
            if tier.id.is_empty() || tier.id == "legacy-tier" {
                tier.id = "free-tier".into();
            }
            (
                DAILY,
                json!({"tier_id":tier.id, "metadata":{"ide_type":"ANTIGRAVITY", "ide_name":"antigravity"}}),
            )
        } else {
            if wanted.is_empty() && tier.user_defined_cloudaicompanion_project {
                return Err(Error::Missing);
            }
            let mut body = json!({"tierId":tier.id,"metadata":metadata});
            if tier.id != "free-tier" {
                body["cloudaicompanionProject"] = json!(wanted);
            }
            (PROD, body)
        };
        for poll in 0..5 {
            if poll != 0 {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            let result: Onboard = self.assist(base, "onboardUser", body.clone()).await?;
            if result.done {
                project.id = project_id(&result.response.cloudaicompanion_project)?;
                if project.id.is_empty() {
                    project.id = wanted.into();
                }
                if project.id.is_empty() {
                    return Err(Error::Missing);
                }
                project.plan = tier.label();
                project.tier = tier.id();
                return Ok(project);
            }
        }
        Err(Error::Timeout)
    }

    async fn unified(&self, token: &antigravity::Token, with_usage: bool) -> Result<Info, Error> {
        let experiences = models::decode(&self.send(vendor::AI_CODE_CONFIG, None).await?)?;
        let models = models::catalog(&experiences);
        let now = self.rt.clock.now();
        let windows = if !with_usage {
            Vec::new()
        } else if let Some(cli) = self.rt.antigravity.as_ref() {
            // A failed installed agy reading is unknown. AI Code may expose a
            // different pool for the same login, so use it only without agy.
            let raw = cli.usage(&self.ready.network, token).await?;
            quota::from_cli(&raw, &experiences)?
        } else {
            quota::from_ai_code(
                &self.send(vendor::AI_CODE_QUOTA, None).await?,
                &experiences,
                now,
            )?
        };
        Ok(Info {
            project: Project {
                plan: token.plan().into(),
                ..Project::default()
            },
            experiences,
            models,
            wires: BTreeMap::new(),
            windows,
            observed_at: now,
        })
    }

    async fn gemini(&self, project: Project, purpose: Purpose) -> Result<Info, Error> {
        let flags = self.assist::<Flags>(PROD, "listExperiments", json!({"project":project.id,"metadata":{
            "ideName":"IDE_UNSPECIFIED", "pluginType":"GEMINI", "ideVersion":code_assist::GEMINI_VERSION,
            "updateChannel":"stable", "duetProject":project.id, "platform":platform(),
        }})).await;
        let flags = if purpose == Purpose::Listing {
            flags?
        } else {
            flags.unwrap_or_default()
        };
        let now = self.rt.clock.now();
        let reading: Result<Buckets, _> = self
            .assist(PROD, "retrieveUserQuota", json!({"project":project.id}))
            .await;
        // On the request path, absent quota is still enough to build wire
        // defaults. Publishing those defaults would hide previously listed models.
        if purpose == Purpose::Listing {
            reading.as_ref().map_err(|error| *error)?;
        }
        let preview = reading
            .as_ref()
            .is_ok_and(|r| r.buckets.iter().any(|b| b.model_id.contains("preview")));
        let wires = flags.wires();
        let models = flags.models(preview);
        let windows = if purpose == Purpose::Usage {
            reading?
                .buckets
                .into_iter()
                .filter(|b| valid_model(&b.model_id))
                .filter_map(|b| {
                    let id = flags.shown(&b.model_id);
                    let mut w = window(id, b.remaining_fraction?, &b.reset_time)?;
                    w.models.extend(
                        wires
                            .iter()
                            .filter(|(_, wire)| *wire == &b.model_id)
                            .map(|(id, _)| id.clone()),
                    );
                    Some(w)
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok(Info {
            project,
            experiences: Vec::new(),
            models,
            wires,
            windows,
            observed_at: now,
        })
    }

    async fn legacy(&self, project: Project) -> Result<Info, Error> {
        let mut tiers = Vec::new();
        for tier in [project.paid.as_deref(), project.tier.as_deref()]
            .into_iter()
            .flatten()
        {
            if !matches!(tier, "free-tier" | "legacy-tier") && !tiers.contains(&tier) {
                tiers.push(tier);
            }
        }
        let mut listing = None;
        for tier in tiers.into_iter().map(Some).chain([None]) {
            let mut body = json!({"project":project.id});
            if let Some(tier) = &tier {
                body["entitlement"] = json!({"userTier":tier});
            }
            if let Ok(value) = self
                .assist::<Legacy>(DAILY, "fetchAvailableModels", body)
                .await
            {
                listing = Some(value);
                break;
            }
        }
        let listing = listing.ok_or(Error::Network)?;
        let ranks = listing.ranks();
        let mut rows = Vec::new();
        let mut windows = Vec::new();
        for (id, entry) in listing.models {
            if entry.disabled
                || !valid_model(&id)
                || matches!(id.as_str(), "gemini-2.5-flash-thinking" | "gemini-2.5-pro")
            {
                continue;
            }
            if let Some(q) = entry.quota_info
                && let Some(mut win) =
                    window(&id, q.remaining_fraction.unwrap_or(0.), &q.reset_time)
            {
                win.models.insert(models::split(&id).0.into());
                windows.push(win);
            }
            let model = Model {
                name: entry.display_name,
                id,
                context: entry.max_tokens,
                output: entry.max_output_tokens,
                image_input: entry.supports_images,
                apis: vec![Protocol::Gemini],
                ..Model::default()
            };
            rows.push((model, entry.model));
        }
        // The original map is sorted by ID. Preserve that order for unranked models.
        rows.sort_by_key(|(model, _)| ranks.get(&model.id).copied().unwrap_or(usize::MAX));
        let experiences = models::legacy(rows)?;
        Ok(Info {
            project,
            models: models::catalog(&experiences),
            experiences,
            wires: BTreeMap::new(),
            windows,
            observed_at: self.rt.clock.now(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Request,
    Usage,
    Listing,
}

pub(super) async fn load(rt: &Runtime, ready: &Ready, with_usage: bool) -> Result<Info, Error> {
    let purpose = if with_usage {
        Purpose::Usage
    } else {
        Purpose::Request
    };
    read(rt, ready, purpose).await
}

pub(super) async fn list(rt: &Runtime, ready: &Ready) -> Result<Vec<Model>, Error> {
    Ok(read(rt, ready, Purpose::Listing).await?.models)
}

async fn read(rt: &Runtime, ready: &Ready, purpose: Purpose) -> Result<Info, Error> {
    let session = Session {
        rt,
        ready,
        agy: ready.row.login.agent != gemini::ID,
    };
    if let Some(token) = &ready.token.unified {
        return session.unified(token, purpose == Purpose::Usage).await;
    }
    let project = session.project().await?;
    if session.agy {
        session.legacy(project).await
    } else {
        session.gemini(project, purpose).await
    }
}

fn label(s: &str) -> Option<&str> {
    (!s.is_empty() && s.len() <= 160 && !s.contains(char::is_control)).then_some(s)
}

fn project_id(value: &Value) -> Result<String, Error> {
    let id = value
        .as_str()
        .or_else(|| value.get("id").and_then(Value::as_str))
        .unwrap_or_default();
    if id.len() > 256 || id.contains(char::is_control) {
        return Err(Error::Network);
    }
    Ok(id.into())
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Tier {
    id: String,
    name: String,
    is_default: bool,
    user_defined_cloudaicompanion_project: bool,
}
impl Tier {
    fn label(&self) -> String {
        label(&self.name)
            .or_else(|| label(&self.id))
            .unwrap_or_default()
            .into()
    }
    fn id(&self) -> Option<String> {
        label(&self.id).map(str::to_owned)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Load {
    current_tier: Option<Tier>,
    paid_tier: Option<Tier>,
    allowed_tiers: Vec<Tier>,
    cloudaicompanion_project: Value,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Onboard {
    done: bool,
    response: Load,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Flags {
    flags: Vec<Flag>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Flag {
    flag_id: u32,
    bool_value: bool,
}

fn platform() -> &'static str {
    use std::env::consts::{ARCH, OS};
    match (OS, ARCH) {
        ("macos", "aarch64") => "DARWIN_ARM64",
        ("macos", "x86_64") => "DARWIN_AMD64",
        ("linux", "aarch64") => "LINUX_ARM64",
        ("linux", "x86_64") => "LINUX_AMD64",
        ("windows", "x86_64") => "WINDOWS_AMD64",
        _ => "PLATFORM_UNSPECIFIED",
    }
}

impl Flags {
    fn has(&self, id: u32) -> bool {
        self.flags.iter().any(|f| f.flag_id == id && f.bool_value)
    }

    fn flash(&self) -> &'static str {
        if self.has(45842815) {
            "gemini-3.8-flash"
        } else {
            "gemini-3.5-flash"
        }
    }
    fn lite(&self) -> &'static str {
        if self.has(45827489) {
            "gemini-3.5-flash-lite"
        } else {
            "gemini-3.1-flash-lite"
        }
    }

    fn models(&self, preview: bool) -> Vec<Model> {
        let no_pro = self.has(45768879);
        let pro = if self.has(45760185) {
            "gemini-3.1-pro-preview"
        } else {
            "gemini-3-pro-preview"
        };
        [
            (pro, preview && !no_pro),
            ("gemini-3-flash-preview", preview),
            (self.flash(), true),
            (self.lite(), true),
            ("gemini-2.5-pro", !no_pro),
            ("gemini-2.5-flash", !self.has(45842815)),
            ("gemini-2.5-flash-lite", true),
        ]
        .into_iter()
        .filter(|(_, available)| *available)
        .map(|(id, _)| Model {
            id: id.into(),
            image_input: Some(true),
            apis: vec![Protocol::Gemini],
            ..Model::default()
        })
        .collect()
    }

    fn wires(&self) -> BTreeMap<String, String> {
        let flash = if self.has(45842815) {
            "gemini-3.8-flash"
        } else {
            "gemini-3-flash"
        };
        [
            ("gemini-3-flash", flash),
            ("gemini-3.5-flash", flash),
            ("gemini-3.8-flash", flash),
            ("gemini-3.1-flash-lite", self.lite()),
            ("gemini-3.5-flash-lite", self.lite()),
        ]
        .into_iter()
        .map(|(a, b)| (a.into(), b.into()))
        .collect()
    }

    fn shown<'a>(&self, id: &'a str) -> &'a str {
        match id {
            "gemini-3-flash" | "gemini-3.5-flash" | "gemini-3.8-flash" => self.flash(),
            "gemini-3.1-flash-lite" | "gemini-3.5-flash-lite" => self.lite(),
            _ => id,
        }
    }
}

#[derive(Deserialize)]
struct Buckets {
    buckets: Vec<Bucket>,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Bucket {
    model_id: String,
    remaining_fraction: Option<f64>,
    reset_time: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Legacy {
    models: BTreeMap<String, LegacyModel>,
    agent_model_sorts: Option<Vec<Picker>>,
}

#[derive(Deserialize)]
struct Picker {
    #[serde(default)]
    groups: Vec<PickerGroup>,
}

#[derive(Deserialize)]
struct PickerGroup {
    #[serde(default, rename = "modelIds")]
    ids: Vec<String>,
}

impl Legacy {
    fn ranks(&self) -> BTreeMap<String, usize> {
        let mut ranks = BTreeMap::new();
        for id in self
            .agent_model_sorts
            .iter()
            .flatten()
            .flat_map(|sort| &sort.groups)
            .flat_map(|group| &group.ids)
        {
            let rank = ranks.len();
            ranks.entry(id.clone()).or_insert(rank);
        }
        ranks
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LegacyModel {
    model: String,
    display_name: String,
    max_tokens: u32,
    max_output_tokens: u32,
    supports_images: Option<bool>,
    disabled: bool,
    quota_info: Option<Bucket>,
}

fn valid_model(id: &str) -> bool {
    label(id).is_some()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !id.starts_with("chat_")
        && !id.starts_with("tab_")
        && !id.ends_with("_vertex")
}

fn window(id: &str, remaining: f64, reset: &str) -> Option<Window> {
    (0. ..=1.).contains(&remaining).then(|| Window {
        pool: id.into(),
        name: id.into(),
        models: [id.to_owned()].into(),
        remaining,
        resets: reset.parse().ok(),
        span: Duration::ZERO,
    })
}
