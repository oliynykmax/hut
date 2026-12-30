use colored::Colorize;

use crate::commands::cache_dir;
use hut::config::HutConfig;
use hut::error::HutResult;
use hut::index::PackagesIndex;
use hut::lockfile::Lockfile;
use hut::resolver::outdated_dependencies;

pub fn cmd_outdated() -> HutResult<()> {
    let (config, config_path) = HutConfig::find()?;
    let lockfile = Lockfile::load(&config_path.with_file_name("hut.lock"))?;
    let index = PackagesIndex::load_builtin()?;
    let updates = outdated_dependencies(&config, &lockfile, &index, &cache_dir())?;

    if updates.is_empty() {
        println!("{}", "All dependencies are up to date.".green());
    }
    for update in updates {
        println!(
            "{} {} → {}{}",
            update.name.bold(),
            update.current.as_deref().unwrap_or("none").red(),
            update.available.green(),
            if update.revision_changed {
                " (new commit)"
            } else {
                ""
            },
        );
    }
    Ok(())
}
