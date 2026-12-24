//! What Hearth Kid (Kotlin) calls: pairing with the PC as a child's phone and reporting this
//! phone's usage, over hearth-core's relay client. Every function returns "" on success, else
//! the error in words, so the Kotlin side needs no exception handling.
//! ponytail: the pairing file is plain JSON in the app's private storage (no Keystore key);
//! it holds only this phone's identity, which can do nothing but report usage.
use hearth_core::{client, AppUse, Body};
use jni::objects::{JClass, JString};
use jni::EnvUnowned;
use std::path::Path;

const FILE: &str = "pairing.json";

fn answer<'a>(mut env: EnvUnowned<'a>, f: impl FnOnce() -> anyhow::Result<String>) -> JString<'a> {
    let out = match f() {
        Ok(s) => s,
        Err(e) => format!("{e:#}"),
    };
    env.with_env(|env| -> Result<_, jni::errors::Error> { JString::from_str(env, out) }).resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

/// Pair with the PC from the text of a `hearthd pair --child` code. Waits up to 30 s for the PC.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_hearth_kid_Native_pair<'a>(env: EnvUnowned<'a>, _: JClass<'a>, dir: JString<'a>, code: JString<'a>, name: JString<'a>) -> JString<'a> {
    let (dir, code, name) = (dir.to_string(), code.to_string(), name.to_string());
    answer(env, || client::pair(&Path::new(&dir).join(FILE), None, &code, &name).map(|()| String::new()))
}

/// "yes" when paired, else "".
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_hearth_kid_Native_paired<'a>(env: EnvUnowned<'a>, _: JClass<'a>, dir: JString<'a>) -> JString<'a> {
    let dir = dir.to_string();
    answer(env, || Ok(if client::is_paired(&Path::new(&dir).join(FILE), None) { "yes".into() } else { String::new() }))
}

/// Send today's totals: `apps` is JSON, `[{"app": "YouTube", "seconds": 600}, …]`; `rules` is
/// the version of the rules this phone has ("" = none), so the PC sends newer ones; `limits`
/// is "off" when app limits are switched off in Accessibility.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_hearth_kid_Native_report<'a>(env: EnvUnowned<'a>, _: JClass<'a>, dir: JString<'a>, day: JString<'a>, apps: JString<'a>, rules: JString<'a>, limits: JString<'a>) -> JString<'a> {
    let (dir, day, apps, rules) = (dir.to_string(), day.to_string(), apps.to_string(), rules.to_string());
    let limits_off = limits.to_string() == "off";
    answer(env, || {
        let apps: Vec<AppUse> = serde_json::from_str(&apps)?;
        // The PC fills in whose phone this is.
        client::send(&Path::new(&dir).join(FILE), None, Body::DeviceUsage { user: String::new(), day, apps, rules, limits_off })?;
        Ok(String::new())
    })
}

/// The newest rules the PC sent since the last call, as JSON (starts with "{"); "" when none
/// came; else the error in words.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_hearth_kid_Native_rules<'a>(env: EnvUnowned<'a>, _: JClass<'a>, dir: JString<'a>) -> JString<'a> {
    let dir = dir.to_string();
    answer(env, || {
        let file = Path::new(&dir).join(FILE);
        let got: Vec<Body> = client::poll(&file, None)?;
        let got: Vec<Body> = got.into_iter().filter_map(|b| hearth_core::join(&dir, b)).collect();
        // The PC changed topic (a phone was unpaired): follow it.
        for b in &got {
            hearth_core::follow_topic(&file, None, b);
        }
        let newest = got.into_iter().rev().find_map(|b| match b {
            Body::KidRules { rules } => Some(rules),
            _ => None,
        });
        Ok(newest.map(|r| serde_json::to_string(&r)).transpose()?.unwrap_or_default())
    })
}
