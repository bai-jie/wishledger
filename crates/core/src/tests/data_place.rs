//! 数据在哪、占多大。只用假的钥匙串和测试目录。

use std::os::unix::fs::symlink;

use super::*;
use crate::{
    data_place::{DataPlace, Elsewhere},
    keyring::tests::Fake,
};

fn place(e: &Env) -> DataPlace {
    match e.run(Command::DataPlace {}) {
        Response::DataPlace(p) => p,
        r => panic!("{r:?}"),
    }
}

#[test]
fn it_says_where_everything_is() {
    let f = Arc::new(Fake::default());
    let k = f.clone();
    let e = Env::with(move |o| {
        o.keyring = k;
        o.keyring_first = true;
        o.usual = true;
        o.config_dir = Some(o.home.join("config"));
    });
    let data = e.options.data_dir.clone();
    let p = place(&e);
    assert_eq!(p.dir, data.display().to_string());
    assert!(p.ledger > 0 && !p.partial);
    assert_eq!((p.secrets, p.elsewhere.len()), (0, 0), "没有的不列");

    // 链接指向的不算进来
    fs::create_dir_all(data.join("staging/1")).unwrap();
    fs::write(data.join("staging/1/f"), [0; 1000]).unwrap();
    e.file("big", &"x".repeat(5000));
    symlink(e.dl("big"), data.join("staging/link")).unwrap();
    assert_eq!(place(&e).other - p.other, 1000);

    e.run(Command::SetSecret {
        id: None,
        title: "k".into(),
        send_to: "api.example.com".into(),
        value: Some(crate::secrets::SecretValue("sk-hidden-value".into())),
        address: false,
    });
    let config = e.options.config_dir.clone().unwrap();
    let ours = config.join("autostart/wishledger-desktop.desktop");
    fs::create_dir_all(ours.parent().unwrap()).unwrap();
    fs::write(&ours, "Exec=\"/opt/w\" --hidden\n").unwrap();
    let other = ours.with_file_name("wishledger-desktop-1.desktop");
    fs::write(other, "Exec=\"/opt/w\" --data-dir \"/other\"\n").unwrap();
    let desktop = config.join("Application Support/wishledger-desktop");
    fs::create_dir_all(&desktop).unwrap();
    let p = place(&e);
    assert!(p.secrets > 0);
    let kept = fs::read_to_string(data.join("secrets.json")).unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(
        p.elsewhere,
        [
            Elsewhere::MasterKey {
                name: kept["master"].as_str().unwrap().into()
            },
            Elsewhere::Autostart {
                file: ours.display().to_string()
            },
            Elsewhere::Desktop {
                dir: desktop.display().to_string()
            },
        ]
    );
}
