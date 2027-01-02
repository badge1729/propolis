//! Advertise the same operations the workspace validates. Tool names select
//! operations, never a second implementation of edits, search or verification.
use crate::protocol::{COMPACT, Op, PRIMARY, Route, SPECS};
use crate::transport::{Client, project_key};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

fn tool_name(op: Op) -> &'static str {
    match op {
        Op::Run => "experiment",
        _ => SPECS[&op]["properties"]["op"]["const"].as_str().unwrap(),
    }
}

pub(super) struct Tools<'a> {
    projects: BTreeMap<String, &'a Arc<Client>>,
}

impl<'a> Tools<'a> {
    pub fn new(clients: &'a [Arc<Client>]) -> Result<Self> {
        let mut projects = BTreeMap::new();
        for client in clients {
            let mut key = project_key(&client.project);
            key.truncate(16);
            ensure!(
                projects.insert(key, client).is_none(),
                "Duplicate MCP workspace"
            );
        }
        ensure!(!projects.is_empty(), "Provide an MCP workspace");
        Ok(Self { projects })
    }

    pub fn list(&self) -> Vec<Value> {
        // Keep the original generic endpoint for returned requests and older clients.
        let raw = json!({
            "name":"propolis_run",
            "description":"Forward returned requests unchanged. For advanced fields send {\"op\":\"schema\",\"for\":\"write\"} with the desired operation, then send the full request here. Use propolis_experiment for programs.",
            "inputSchema":{"type":"object","properties":{"op":{"type":"string","default":"context"}},"required":[],"additionalProperties":true},
            "annotations":{"readOnlyHint":false}
        });
        let named = PRIMARY.iter().map(|entry| {
            let schema = &COMPACT[&entry.op];
            json!({
                "name":format!("propolis_{}", tool_name(entry.op)),
                "description":entry.description,
                "inputSchema":schema,
                "annotations":{"readOnlyHint":entry.read_only}
            })
        });
        let mut tools: Vec<_> = std::iter::once(raw).chain(named).collect();
        if self.projects.len() > 1 {
            let ids = self.projects.keys().collect::<Vec<_>>();
            for tool in &mut tools {
                let schema = &mut tool["inputSchema"];
                schema["properties"]["workspace"] = json!({"type":"string","enum":ids});
                schema["required"]
                    .as_array_mut()
                    .unwrap()
                    .push("workspace".into());
            }
        }
        tools
    }

    pub fn instructions(&self) -> String {
        let mut text = format!(
            "{} {} {} {}",
            crate::WORKSPACE_HINT,
            super::INSTRUCTIONS,
            crate::protocol::GOAL,
            crate::WRITING_HINT
        );
        if self.projects.len() == 1 {
            text.push_str(" Project: ");
            text.push_str(&json!(self.projects.values().next().unwrap().project).to_string());
        } else {
            text.push_str(" Supply workspace on every call. Authorized workspace IDs and paths: ");
            let paths: BTreeMap<_, _> = self
                .projects
                .iter()
                .map(|(id, c)| (id, &c.project))
                .collect();
            text.push_str(&json!(paths).to_string());
        }
        text
    }

    pub fn resolve(&self, params: &mut Value) -> Result<(Arc<Client>, Route, Value), &'static str> {
        let mut args = params
            .get_mut("arguments")
            .map(Value::take)
            .unwrap_or_else(|| json!({}));
        let name = params["name"]
            .as_str()
            .and_then(|n| n.strip_prefix("propolis_"))
            .ok_or("Unknown tool")?;
        let fields = args
            .as_object_mut()
            .ok_or("Tool arguments must be a JSON object")?;
        let (client, route) = match fields.remove("workspace") {
            None if self.projects.len() == 1 => {
                (self.projects.values().next().unwrap(), Route::default())
            }
            Some(Value::String(id)) => {
                let (key, client) = self
                    .projects
                    .get_key_value(&id)
                    .ok_or("Unknown workspace ID")?;
                (
                    client,
                    Route(Some(
                        u64::from_str_radix(key, 16).map_err(|_| "Invalid workspace ID")?,
                    )),
                )
            }
            _ => return Err("Supply one of the configured workspace IDs"),
        };
        if name != "run" {
            let op = PRIMARY
                .iter()
                .find(|entry| name == tool_name(entry.op))
                .ok_or("Unknown tool")?
                .op;
            // Keep aliases and operation overrides out of named tools. In
            // particular a read-only tool must never dispatch a mutation.
            if fields
                .keys()
                .any(|key| COMPACT[&op]["properties"].get(key).is_none())
            {
                return Err("Unexpected tool field. Send raw requests through propolis_run");
            }
            fields.insert("op".into(), json!(op));
        }
        // Bound only the caller's wait. Execution budgets and evidence are unchanged.
        if fields.get("op").is_some_and(|op| op == "finalize") {
            fields.entry("waitMs").or_insert(json!(crate::JOB_WAIT_MS));
        }
        if let Some(wait) = fields.get_mut("waitMs")
            && wait.as_u64().is_some_and(|ms| ms > crate::JOB_WAIT_MS)
        {
            *wait = json!(crate::JOB_WAIT_MS);
        }
        Ok((Arc::clone(client), route, args))
    }
}
