//! “现成的应用”里的小样：照 `apps/<应用>/look.json` 里编的数据，运行应用自己的 `view` 画出来，
//! 存进网页的 `sample-looks.json`。用户看小样时不用再运行应用。应用的界面变了，要重新生成。

use super::*;
use crate::{
    bundled,
    helper::Helper,
    runs::{Context, PastRun},
    sandbox::{Host, SandboxLimits, Stopped, strip_types},
    types::{ErrorCode, Reply, RequestError},
    ui::{self, view::View, walk::World},
};

/// 画的时候给应用看的。
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Look {
    now: String,
    #[serde(default)]
    settings: BTreeMap<String, String>,
    #[serde(default)]
    next_run: Option<String>,
    #[serde(default)]
    runs: Vec<PastRun>,
    #[serde(default)]
    data: BTreeMap<String, Value>,
    #[serde(default)]
    ports: Vec<Value>,
}

struct Shown(Mutex<World>);

impl Host for Shown {
    fn request(&self, capability: &str, args: Value, _reason: Option<String>) -> Reply {
        match self.0.lock().unwrap().read(capability, &args) {
            Some(r) => r.into(),
            None => Reply::Error(RequestError::new(ErrorCode::Denied, capability)),
        }
    }
    fn log(&self, _line: &str) {}
    fn cancelled(&self) -> Option<Stopped> {
        None
    }
}

fn draw(p: &Package, look: Look) -> View {
    let limits = Limits::default();
    let sandbox = SandboxLimits {
        memory: limits.memory,
        message_bytes: limits.message_bytes,
    };
    let helper = Some(&Helper::current().unwrap());
    let code = strip_types(helper, "main", &p.sources["main"], &sandbox, &|| None).unwrap();
    let mut settings = p.manifest.default_settings();
    settings.extend(look.settings);
    let context = Context {
        settings,
        next_run: look.next_run,
        runs: look.runs,
        search: None,
    };
    let world = World::new(Some(&Example {
        now: Some(look.now),
        data: look.data,
        ports: look.ports,
        ..Default::default()
    }));
    let host = Shown(Mutex::new(world));
    let time = Duration::from_secs(20);
    ui::draw(helper, &code, &context, &host, time, &sandbox).unwrap()
}

/// 点开才看得到的不要，小样点不了。
fn trim(v: &mut Value) {
    if let Value::Object(o) = v
        && o.remove("detail").is_some()
    {
        o.remove("quick");
    }
    match v {
        Value::Object(o) => o.values_mut().for_each(trim),
        Value::Array(a) => a.iter_mut().for_each(trim),
        _ => {}
    }
}

#[test]
fn generated_sample_looks_are_current() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut lines = vec![];
    for p in bundled::read(false) {
        let id = &p.manifest.id;
        let path = root.join("../../apps").join(id).join("look.json");
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let look = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{id}：{e}"));
        let mut view = json!(draw(&p, look));
        trim(&mut view);
        lines.push(format!("{}: {view}", json!(id)));
    }
    let now = format!("{{\n{}\n}}\n", lines.join(",\n"));
    let path = root.join("src/web/assets/sample-looks.json");
    if std::env::var_os("UPDATE_GENERATED").is_some() {
        fs::write(&path, &now).unwrap();
    }
    assert!(
        fs::read_to_string(&path).unwrap_or_default() == now,
        "{} 过期了，运行 UPDATE_GENERATED=1 cargo test -p wishledger-core generated",
        path.display()
    );
}
