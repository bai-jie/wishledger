//! 这台机器的状态（`builtin/sys.rs`）。`proc`、`sys` 和磁盘都是假的。

use super::{copy::Fake, *};

const GB: u64 = 1_000_000_000;

fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let p = root.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }
}

fn asks(body: &str) -> Package {
    let m = json!({
        "settings": {
            "folder": {"title": "看哪里", "type": "folder"},
            "other": {"title": "别的", "type": "text", "default": "~/Downloads"},
        },
        "permissions": {"sys.info": true},
    });
    let code = format!(
        "const ask = async (folders?: string[]) => {{ try {{ return await sys.info({{ folders }}); }} catch (e) {{ return e.code; }} }};
         const {{ folder }} = context.settings; {body}"
    );
    package("c", 1, m, &actor(&code))
}

fn ask(e: &Env, folder: &str, body: &str) -> RunDetail {
    e.install(asks(body));
    e.run(Command::SetSettings {
        app: "c".into(),
        values: [("folder".into(), folder.into())].into(),
    });
    e.finish_pending("c");
    e.trigger("c")
}

#[test]
fn it_tells_how_the_machine_is_doing() {
    let disks = Arc::new(Fake::default());
    let e = Env::with(|o| {
        o.disks = disks.clone();
        o.system_root = o.home.join("机器");
        write(
            &o.system_root,
            &[
                (
                    "proc/meminfo",
                    "MemTotal:       16000000 kB\nMemFree:          100000 kB\nMemAvailable:    8000000 kB\n",
                ),
                ("proc/loadavg", "0.52 1.25 2.00 2/1234 56789\n"),
                ("proc/uptime", "93784.12 700000.00\n"),
                ("sys/class/power_supply/AC/type", "Mains\n"),
                ("sys/class/power_supply/BAT0/type", "Battery\n"),
                ("sys/class/power_supply/BAT0/capacity", "80\n"),
                ("sys/class/power_supply/BAT0/energy_full", "30000000\n"),
                ("sys/class/power_supply/BAT0/status", "Discharging\n"),
                ("sys/class/power_supply/BAT1/type", "Battery\n"),
                ("sys/class/power_supply/BAT1/capacity", "20\n"),
                ("sys/class/power_supply/BAT1/energy_full", "10000000\n"),
                ("sys/class/power_supply/BAT1/status", "Not charging\n"),
                // 鼠标的
                ("sys/class/power_supply/hid/type", "Battery\n"),
                ("sys/class/power_supply/hid/scope", "Device\n"),
                ("sys/class/power_supply/hid/capacity", "1\n"),
            ],
        );
    });
    let home = e.options.home.clone();
    fs::create_dir_all(home.join("U盘/备份")).unwrap();
    disks.plug(&home.join("U盘"), 5 * GB);
    let r = ask(&e, "~/U盘/备份", "await ask([folder]);");
    let r = r.operations[0].reply.as_ref().unwrap();
    let system = json!({"id": 0, "total": 1000 * GB, "free": 1000 * GB});
    assert_eq!((&r["system"], &r["home"]), (&system, &system), "同一个磁盘");
    assert_eq!(
        r["folders"],
        json!([{"id": 1, "total": 5 * GB, "free": 5 * GB}])
    );
    assert_eq!(
        r["memory"],
        json!({"total": 16_384_000_000_u64, "available": 8_192_000_000_u64})
    );
    assert_eq!(
        r["load"],
        json!({"one": 0.52, "five": 1.25, "fifteen": 2.0})
    );
    assert_eq!(r["uptime_s"], 93784);
    assert_eq!(r["battery"], json!({"percent": 65, "charging": true}));
    assert!(r["cpus"].as_u64().unwrap() >= 1);
    // 只有这几样：主机名、用户名、网络地址、别的程序都不给
    let mut keys: Vec<_> = r.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    let want = [
        "battery", "cpus", "folders", "home", "load", "memory", "system", "uptime_s",
    ];
    assert_eq!(keys, want);
}

#[test]
fn what_cannot_be_known_is_left_out() {
    let e = Env::with(|o| {
        o.system_root = o.home.join("机器");
        // 内容看不懂的，也当作没有
        write(
            &o.system_root,
            &[
                ("proc/meminfo", "MemTotal: 很多\n"),
                ("proc/loadavg", "0.1\n"),
            ],
        );
    });
    let r = ask(&e, "~/没有这个", "await ask([folder]);");
    let r = r.operations[0].reply.as_ref().unwrap();
    assert_eq!(r["folders"], json!([null]), "磁盘没有接上");
    for k in ["memory", "load", "uptime_s", "battery"] {
        assert!(r.get(k).is_none_or(Value::is_null), "{k}：{r}");
    }
    assert!(r["home"]["total"].as_u64().unwrap() > 0);
}

/// 只能问用户在设置里选的文件夹：不然就能试出别处有没有某个文件夹。
#[test]
fn only_chosen_folders_can_be_asked_about() {
    let e = Env::new();
    fs::create_dir(e.options.home.join(".ssh")).unwrap();
    let r = ask(
        &e,
        "~/.ssh",
        "return [await ask(['~/Downloads']), await ask([context.settings.other]), await ask([folder]), typeof await ask()].join();",
    );
    assert_eq!(says(&r), "denied,denied,denied,object");
}
