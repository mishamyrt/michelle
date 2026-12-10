use std::{
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

fn call(code: &str) -> (&str, Value) {
    ("tools/call", json!({"name":"js","arguments":{"code":code}}))
}

fn exchange(command: &mut Command, requests: &[(&str, Value)]) -> Result<Vec<Value>> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {command:?}"))?;
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes)?;
        Ok::<_, std::io::Error>(bytes)
    });
    let result = (|| {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"michelle-smoke","version":"1"}
            }})
        )?;
        for (index, (method, params)) in requests.iter().enumerate() {
            writeln!(
                stdin,
                "{}",
                json!({"jsonrpc":"2.0","id":index+1,"method":method,"params":params})
            )?;
        }
        drop(stdin);
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "REPL exited with {status}");
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "REPL smoke test timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let bytes = reader
        .join()
        .map_err(|_| anyhow::anyhow!("REPL reader failed"))??;
    result?;
    let stdout = String::from_utf8(bytes)?;
    let responses = stdout
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut results = Vec::new();
    for index in 0..=requests.len() {
        let reply = responses
            .iter()
            .find(|response| response["id"] == index)
            .with_context(|| format!("missing response {index}: {stdout}"))?;
        ensure!(reply.get("error").is_none(), "JSON-RPC error: {reply}");
        let result = &reply["result"];
        ensure!(result["isError"] != true, "tool call failed: {result}");
        if index != 0 {
            results.push(result.clone());
        }
    }
    Ok(results)
}

fn result_text(result: &Value) -> Result<&str> {
    result["content"][0]["text"]
        .as_str()
        .context("missing REPL response text")
}

pub fn repl(executable: &str) -> Result<()> {
    let results = exchange(
        &mut Command::new(executable),
        &[("tools/list", json!({})), call("jsRepl.write(typeof cua)")],
    )?;
    let tools = results[0]["tools"]
        .as_array()
        .context("missing REPL tools")?;
    ensure!(
        tools
            .iter()
            .map(|tool| tool["name"].as_str())
            .eq([Some("js"), Some("js_reset")]),
        "unexpected REPL tools"
    );
    ensure!(
        result_text(&results[1])? == "undefined",
        "REPL initialized Computer Use eagerly"
    );
    Ok(())
}

pub fn computer_use(repl: &str, helper: &str, expect_cursor: bool) -> Result<()> {
    let helper = Path::new(helper).canonicalize()?;
    if helper.to_string_lossy().contains(".app/Contents/MacOS/") {
        let mut status = Command::new(&helper)
            .arg("status")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        status.stdin.take().unwrap().write_all(b"{}")?;
        let output = status.wait_with_output()?;
        ensure!(output.status.success(), "helper status failed");
        let value: Value = serde_json::from_slice(&output.stdout)?;
        ensure!(
            value["success"] == true
                && value["permissions"]["screenRecording"].is_boolean()
                && value["permissions"]["accessibility"].is_boolean(),
            "invalid helper status"
        );
    }
    let catalog: Value =
        serde_json::from_slice(&super::output(Command::new(&helper).arg("list-tools"))?)?;
    let names = catalog["tools"]
        .as_array()
        .context("missing native tools")?
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .filter(|name| *name != "bring_to_front")
        .collect::<Vec<_>>();
    for required in ["list_apps", "get_window_state", "click"] {
        ensure!(names.contains(&required), "missing {required}");
    }
    let names_json = serde_json::to_string(&names)?;
    let cursor = if expect_cursor {
        r#"
        await cua.start_session({ session: "michelle-cursor-smoke" });
        var cursor = await cua.get_agent_cursor_state({ session: "michelle-cursor-smoke" });
        await cua.end_session({ session: "michelle-cursor-smoke" });
        if (cursor.isError || cursor.structuredContent.enabled !== true) throw Error("cursor unavailable");
    "#
    } else {
        ""
    };
    let code = format!(
        r#"
        await setupComputerUseRuntime({{ globals: globalThis }});
        var tools = {names_json};
        if (!tools.every(name => Object.hasOwn(cua, name) && typeof cua[name] === "function")) throw Error("missing SDK methods");
        if ("list_tools" in cua || "call_tool" in cua || "bring_to_front" in cua) throw Error("unexpected SDK API");
        if (cua.platform !== "macos" || !Object.isFrozen(cua)) throw Error("invalid SDK");
        if ((await cua.get_config()).isError) throw Error("configuration failed");
        var refusal = await cua.get_window_state({{}});
        if (!refusal.isError || !Array.isArray(refusal.content)) throw Error("invalid missing-ID refusal");
        {cursor}
        var getConfig = cua.get_config;
        var next = await getConfig({{}});
        if (next.isError || !next.structuredContent || await setupComputerUseRuntime({{ globals: globalThis }}) !== cua) throw Error("invalid cached SDK");
        var invalid = false;
        try {{ await cua.get_config([]); }} catch (error) {{ invalid = error instanceof TypeError; }}
        if (!invalid) throw Error("accepted invalid arguments");
        jsRepl.write("ok");
    "#
    );
    let workdir = tempfile::tempdir()?;
    let results = exchange(
        Command::new(repl)
            .env("MICHELLE_COMPUTER_USE_SERVER", helper)
            .env("MICHELLE_COMPUTER_USE_PROCESS_DIRECTORY", workdir.path()),
        &[
            call("jsRepl.write(typeof cua)"),
            call(&code),
            call(
                r#"await jsRepl.emitImage({ type: "image", mimeType: "image/png", data: "cG5n" })"#,
            ),
            ("tools/call", json!({"name":"js_reset","arguments":{}})),
            call("jsRepl.write(typeof cua)"),
            call(
                "await setupComputerUseRuntime({ globals: globalThis }); jsRepl.write(JSON.stringify(await cua.get_config()))",
            ),
        ],
    )?;
    ensure!(
        result_text(&results[0])? == "undefined" && result_text(&results[1])? == "ok",
        "SDK setup failed"
    );
    ensure!(
        results[2]["content"]
            .as_array()
            .context("missing image content")?
            .iter()
            .any(|entry| entry["type"] == "image" && entry["data"] == "cG5n"),
        "synthetic image missing"
    );
    ensure!(
        result_text(&results[4])? == "undefined",
        "REPL reset did not clear SDK"
    );
    if serde_json::from_str::<Value>(result_text(&results[5])?)?["isError"] == true {
        bail!("SDK reconnect failed");
    }
    println!(
        "Cua SDK smoke passed ({} native methods; refusal, images, reset and reconnect).",
        names.len()
    );
    Ok(())
}
