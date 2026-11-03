// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::client::{Client, Result};
use crate::{config::scripts::WrapperScriptConfig, list::TestList};
use std::{
    ptr,
    sync::{Arc, Mutex},
};
use tokio::sync::OnceCell;

type Entry<'a> = (&'a WrapperScriptConfig, Arc<OnceCell<Result<Arc<Client>>>>);

#[derive(Debug, Default)]
pub(in crate::runner) struct Wrappers<'a> {
    entries: Mutex<Vec<Entry<'a>>>,
}

impl<'a> Wrappers<'a> {
    pub async fn get(
        &self,
        config: &'a WrapperScriptConfig,
        tests: &TestList<'_>,
    ) -> Result<Arc<Client>> {
        let cell = {
            let mut entries = self.entries.lock().expect("wrapper registry lock poisoned");
            if let Some((_, cell)) = entries
                .iter()
                .find(|(candidate, _)| ptr::eq(*candidate, config))
            {
                cell.clone()
            } else {
                let cell = Arc::new(OnceCell::new());
                entries.push((config, cell.clone()));
                cell
            }
        };
        cell.get_or_init(|| async {
            let mut command = std::process::Command::new(config.command.program(
                tests.workspace_root(),
                &tests.rust_build_meta().target_directory,
            ));
            command
                .args(&config.command.args)
                .current_dir(tests.workspace_root())
                .env("NEXTEST_WORKSPACE_ROOT", tests.workspace_root())
                .env_remove("NEXTEST_RUN_WRAPPER_REPORT");
            tests.cargo_env().apply_env(&mut command);
            config.command.env.apply_env(&mut command);
            // The server has its own lifecycle, independent of test process groups.
            super::super::os::set_process_group(&mut command);
            Client::start(command, tests.workspace_root().to_string()).await
        })
        .await
        .clone()
    }

    pub async fn shutdown(&self) {
        let entries =
            std::mem::take(&mut *self.entries.lock().expect("wrapper registry lock poisoned"));
        for (_, cell) in entries {
            if let Some(Ok(client)) = cell.get() {
                client.shutdown().await;
            }
        }
    }
}
