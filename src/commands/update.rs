//! `update`: the newest release in place of this program, one step per line like the installer.
use super::uninstall::shown;
use super::{Ctx, Mark, Result, say, show_step, spinning};
use crate::cli::{VERSION, messages as m};
use crate::infra::update as files;
use crate::update::Version;

pub(super) fn run(ctx: &mut Ctx) -> Result<i32> {
    let exe = ctx.system.exe()?;
    let mirror = (ctx.env)("SPENDBRANCH_DOWNLOAD_URL").filter(|v| !v.is_empty());
    let mirror = mirror.as_deref();
    let target = files::target(ctx.system.platform());
    let newest = spinning(ctx, "Check", m::UPDATE_CHECKING, &|| {
        files::newest(mirror, &target)
    })?;
    let newest = match newest {
        Ok(newest) => newest,
        Err(why) => return say(ctx, &m::update_not_checked(&why), 1),
    };
    if Version::parse(VERSION).is_some_and(|current| newest.version <= current) {
        return say(ctx, &m::update_not_needed(VERSION), 0);
    }
    let bytes = match spinning(ctx, "Download", &newest.name, &|| {
        files::download(mirror, &newest)
    })? {
        Ok(bytes) => bytes,
        Err(why) => return stopped(ctx, "Download", &why),
    };
    show_step(ctx, Mark::Ok, "Download", &newest.name, "", true)?;
    if !files::matches(&newest, &bytes) {
        return stopped(ctx, "Verify", m::UPDATE_BAD_CHECKSUM);
    }
    show_step(ctx, Mark::Ok, "Verify", m::UPDATE_VERIFIED, "", true)?;
    if let Err(why) = files::install(ctx.system, ctx.env, &newest, &bytes, &exe) {
        return stopped(ctx, "Install", &why);
    }
    let place = shown(ctx, &exe.display().to_string());
    let detail = m::updated(&place, &newest.version.to_string(), VERSION);
    show_step(ctx, Mark::Ok, "Install", &detail, "", false)?;
    Ok(0)
}

fn stopped(ctx: &mut Ctx, label: &str, why: &str) -> Result<i32> {
    show_step(ctx, Mark::Bad, label, &m::update_stopped(why), "", false)?;
    Ok(1)
}
