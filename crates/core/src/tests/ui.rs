//! 按条存取的数据（`state.list`）和应用界面。

use super::*;

#[test]
fn state_list_goes_through_keys_in_order() {
    let e = Env::new();
    // 预演时后面的列出看得到前面的写入
    e.install(package(
        "items",
        1,
        json!({"permissions": {"state": true}}),
        &actor(
            r#"
      const keys = async (a: any) => {
        const r = await state.list(a);
        return r.items.map((i) => `${i.key}=${i.value}`).join() + (r.next ? `>${r.next}` : "");
      };
      if (!(await state.get({ key: "on" })).value) {
        for (const k of ["b/1", "a/3", "a/1", "a/2", "ab", "a/\u{10FFFF}x"]) await state.set({ key: k, value: k.length });
        await state.set({ key: "on", value: 1 });
        await state.set({ key: "a/2", value: null });
        await state.set({ key: "a/3", value: "改" });
        return await keys({ prefix: "a/" });
      }
      return [
        await keys({ prefix: "a/", limit: 1 }),
        await keys({ prefix: "a/", limit: 2, after: "a/1" }),
        await keys({ prefix: "a/", descending: true, after: "a/\u{10FFFF}x" }),
        await keys({}),
        await keys({ prefix: "没有" }),
      ].join(" | ");"#,
        ),
    ));
    e.confirm_permissions("items");
    let plan = e.preview("items");
    let all = "a/1=3,a/3=改,a/\u{10FFFF}x=4";
    assert_eq!(plan.app_says.as_deref(), Some(all));
    e.confirm(plan.id);
    assert_eq!(
        says(&e.trigger("items")),
        format!("a/1=3>a/1 | a/3=改,a/\u{10FFFF}x=4 | a/3=改,a/1=3 | {all},ab=2,b/1=3,on=1 | ")
    );
    // 账本里只有条数和大小，没有内容
    let replies: Vec<Value> = e
        .records(RecordType::Reply)
        .into_iter()
        .map(|r| r.body["reply"]["ok"].clone())
        .filter(|r| !r["count"].is_null())
        .collect();
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[1]["count"], 1);
    assert!(!json!(replies).to_string().contains('改'));
}

#[test]
fn state_list_is_limited_in_size_and_to_the_app() {
    let e = Env::new();
    let d = run_code(
        &e,
        json!({}),
        r#"for (let i = 0; i < 5; i++) await state.set({ key: `x/${i}`, value: "长".repeat(100000) });
           const sizes = []; let after;
           for (;;) {
             const r = await state.list({ prefix: "x/", after });
             sizes.push(r.items.length);
             if (!r.next) break;
             after = r.next;
           }
           const bad = [];
           for (const a of [{ limit: 0 }, { limit: 1001 }, { prefix: "a".repeat(201) }]) {
             try { await state.list(a); } catch (e) { bad.push((e as RequestError).code); }
           }
           return sizes.join() + " " + bad.join();"#,
    );
    assert_eq!(
        says(&d),
        "3,2 invalid_args,invalid_args,invalid_args",
        "一次最多 1 MB"
    );
    let d = run_code(&e, json!({}), "return (await state.list({})).items.map((i) => i.key).join();");
    assert_eq!(says(&d), "on");
}
