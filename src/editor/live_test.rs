//! An opt-in test using a private editor profile and disposable environment.
use super::*;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, thread, time::Instant};

const NAME: &str = "studio-editor-owned";

struct Fixture {
    root: tempfile::TempDir,
    runtime: Runtime,
    code_binary: PathBuf,
}

impl Fixture {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = self
            .runtime
            .command_args(args.iter().map(Into::into).collect())
            .unwrap();
        command.env("DOCKER_CONFIG", self.root.path().join("docker"));
        command
    }

    fn run(&self, args: &[&str]) -> Vec<u8> {
        let result = runtime::capture(
            &mut self.command(args),
            Duration::from_secs(300),
            4 * 1024 * 1024,
            &AtomicBool::new(false),
        );
        if result.is_err() {
            self.capture_failure();
        }
        result.unwrap()
    }

    fn capture_failure(&self) {
        use std::io::{Read, Seek, SeekFrom};
        let Some(destination) = std::env::var_os("STUDIO_EDITOR_TEST_ARTIFACTS").map(PathBuf::from)
        else {
            return;
        };
        let _ = fs::create_dir_all(&destination);
        let vms = self.root.path().join("state/Library/Caches/smolvm/vms");
        if let Ok(entries) = fs::read_dir(vms) {
            for entry in entries.flatten() {
                for name in [
                    "agent-console.log",
                    "agent-startup-error.log",
                    "workload.log",
                ] {
                    if let Ok(mut file) = fs::File::open(entry.path().join(name)) {
                        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
                        let _ = file.seek(SeekFrom::Start(len.saturating_sub(256 * 1024)));
                        let mut bytes = Vec::new();
                        let _ = file.take(256 * 1024).read_to_end(&mut bytes);
                        let _ = fs::write(destination.join(name), bytes);
                    }
                }
            }
        }
    }

    fn close_editor(&self) {
        let Ok(pid) = fs::read_to_string(self.root.path().join("editor.pid")) else {
            return;
        };
        let pid: i32 = pid.trim().parse().unwrap();
        let result = Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .unwrap();
        if result.status.success() {
            let path = String::from_utf8(result.stdout).unwrap();
            assert_eq!(
                Path::new(path.trim()).canonicalize().unwrap(),
                self.code_binary.canonicalize().unwrap()
            );
            // Only the PID recorded by our private launcher, after verifying its executable.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while unsafe { libc::kill(pid, 0) } == 0 {
                assert!(Instant::now() < deadline, "owned editor did not close");
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.close_editor();
        let _ = runtime::capture(
            &mut self.command(&["_engine", "machine", "delete", "--name", NAME, "--force"]),
            Duration::from_secs(60),
            LIMIT,
            &AtomicBool::new(false),
        );
    }
}

#[test]
#[ignore = "requires an isolated Smol bundle, VS Code, Remote SSH, and a working macOS hypervisor"]
fn editor_action_cold_starts_and_edits_without_changing_existing_preferences() {
    let bundle =
        PathBuf::from(std::env::var_os("STUDIO_EDITOR_TEST_BUNDLE").expect("owned Smol bundle"));
    let app = PathBuf::from(std::env::var_os("STUDIO_EDITOR_TEST_APP").expect("owned VS Code app"));
    let extensions = PathBuf::from(
        std::env::var_os("STUDIO_EDITOR_TEST_EXTENSIONS").expect("owned extensions directory"),
    );
    let home = directories::BaseDirs::new().unwrap();
    let root = tempfile::Builder::new()
        .prefix(".studio-ide-")
        .tempdir_in(home.home_dir())
        .unwrap();
    let fixture = Fixture {
        runtime: Runtime {
            executable: bundle.join("smol"),
            state_dir: Some(root.path().join("state")),
        },
        code_binary: app.join("Contents/MacOS/Code"),
        root,
    };
    let root = fixture.root.path();
    fs::create_dir(root.join("docker")).unwrap();
    fixture.run(&[
        "machine",
        "create",
        "--local",
        "--name",
        NAME,
        "--image",
        "public.ecr.aws/docker/library/ubuntu:24.04",
        "--workdir",
        "/root",
        "--net",
        "--cpus",
        "2",
        "--mem",
        "1536",
        "--storage",
        "3",
        "--overlay",
        "3",
    ]);
    fixture.run(&["machine", "start", "--local", "--name", NAME]);
    fixture.run(&["machine", "exec", "--local", "--name", NAME, "--", "/bin/sh", "-ec", "export DEBIAN_FRONTEND=noninteractive; apt-get update -qq; apt-get install -y -qq bash libstdc++6 ca-certificates curl tar gzip procps; mkdir -p /root"]);
    fixture.run(&["machine", "stop", "--local", "--name", NAME]);

    let profile = root.join("profile");
    fs::create_dir_all(profile.join("User")).unwrap();
    let settings = profile.join("User/settings.json");
    // Trust is disabled only in this disposable automation profile; the app
    // never disables it or changes editor preferences in normal use.
    fs::write(
        &settings,
        serde_json::to_vec_pretty(&serde_json::json!({
            "remote.SSH.configFile": root.join(".ssh/config"), "editor.fontSize":17,
            "security.workspace.trust.enabled":false, "workbench.startupEditor":"none",
            "telemetry.telemetryLevel":"off", "update.mode":"none", "extensions.autoUpdate":false,
            "extensions.autoCheckUpdates":false, "window.restoreWindows":"none"
        }))
        .unwrap(),
    )
    .unwrap();
    let extension = root.join("probe");
    fs::create_dir(&extension).unwrap();
    fs::write(extension.join("package.json"), serde_json::to_vec(&serde_json::json!({
        "name":"studio-owned-probe","publisher":"smol-owned-validation","version":"0.0.1",
        "engines":{"vscode":"^1.95.0"},"activationEvents":["onStartupFinished"],"main":"extension.js","extensionKind":["ui"]
    })).unwrap()).unwrap();
    let report = root.join("probe.json");
    let js = r#"const vscode=require('vscode'), fs=require('fs');
exports.activate=async()=>{let terminal;try{
 const folder=vscode.workspace.workspaceFolders?.[0];
 if(folder?.uri.scheme!=='vscode-remote')throw new Error('not attached to remote workspace');
 const uri=vscode.Uri.joinPath(folder.uri,'studio-test.js');
 await vscode.workspace.fs.writeFile(uri,Buffer.from('console.log(42);\n'));
 const doc=await vscode.workspace.openTextDocument(uri);await vscode.window.showTextDocument(doc);
 const edit=new vscode.WorkspaceEdit();edit.replace(uri,new vscode.Range(doc.positionAt(0),doc.positionAt(doc.getText().length)),'console.log(43);\n');
 if(!await vscode.workspace.applyEdit(edit)||!await doc.save())throw new Error('save failed');
 terminal=vscode.window.createTerminal({name:'Owned Studio editor probe'});terminal.sendText('printf studio-terminal-ok > /root/terminal-marker',true);
 let ok=false;const marker=vscode.Uri.joinPath(folder.uri,'terminal-marker');
 for(let i=0;i<60;i++){try{if(Buffer.from(await vscode.workspace.fs.readFile(marker)).toString()==='studio-terminal-ok'){ok=true;break;}}catch(_){}await new Promise(r=>setTimeout(r,500));}
 if(!ok)throw new Error('terminal failed');
 fs.writeFileSync(OUTPUT,JSON.stringify({state:'passed',folder:folder.uri.toString()}));
}catch(error){fs.writeFileSync(OUTPUT,JSON.stringify({state:'failed',error:String(error.stack||error)}));}finally{if(terminal)terminal.dispose();}};"#;
    fs::write(
        extension.join("extension.js"),
        js.replace("OUTPUT", &serde_json::to_string(&report).unwrap()),
    )
    .unwrap();
    // CLI queries use the real editor CLI; launching records the main PID so
    // cleanup never searches for or terminates another editor window.
    let helper = root.join("editor-launcher");
    let data = serde_json::json!({"cli":app.join("Contents/Resources/app/bin/code"),"binary":fixture.code_binary,
        "profile":profile,"extensions":extensions,"extension":extension,"root":root});
    let python = format!(
        r#"#!/usr/bin/python3
import json,subprocess,sys,pathlib,os
d=json.loads({data:?})
args=['--user-data-dir',d['profile'],'--extensions-dir',d['extensions']]
env={{k:v for k,v in os.environ.items() if not k.startswith(('SMOLVM_','SMOL_CLOUD_','DYLD_','ELECTRON_','VSCODE_'))}}
if '--new-window' in sys.argv:
 with open(pathlib.Path(d['root'])/'editor.log','w') as log:
  p=subprocess.Popen([d['binary'],*args,'--extensionDevelopmentPath',d['extension'],*sys.argv[1:]],env=env,stdout=log,stderr=subprocess.STDOUT)
 pathlib.Path(d['root'],'editor.pid').write_text(str(p.pid))
else:
 sys.exit(subprocess.call([d['cli'],*args,*sys.argv[1:]],env=env))
"#,
        data = data.to_string()
    );
    crate::test_support::write_executable(&helper, python).unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    let opened = open_with(
        &fixture.runtime,
        NAME,
        root,
        || Ok(Command::new(&helper)),
        &AtomicBool::new(false),
    );
    if opened.is_err() {
        fixture.capture_failure();
    }
    opened.unwrap();
    let deadline = Instant::now() + Duration::from_secs(180);
    let result = loop {
        if let Ok(bytes) = fs::read(&report)
            && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        {
            break value;
        }
        assert!(
            Instant::now() < deadline,
            "editor did not attach; log: {}",
            fs::read_to_string(root.join("editor.log")).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(250));
    };
    assert_eq!(result["state"], "passed", "{result}");
    assert_eq!(
        fixture.run(&[
            "machine",
            "exec",
            "--local",
            "--name",
            NAME,
            "--",
            "cat",
            "/root/studio-test.js"
        ]),
        b"console.log(43);\n"
    );
    assert_eq!(
        fixture.run(&[
            "machine",
            "exec",
            "--local",
            "--name",
            NAME,
            "--",
            "cat",
            "/root/terminal-marker"
        ]),
        b"studio-terminal-ok"
    );
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    assert_eq!(saved["editor.fontSize"], 17);
    assert_eq!(
        saved["remote.SSH.configFile"],
        root.join(".ssh/config").to_str().unwrap()
    );
    fixture.close_editor();
    fixture.run(&["_engine", "machine", "delete", "--name", NAME, "--force"]);
    let machines: serde_json::Value =
        serde_json::from_slice(&fixture.run(&["_engine", "machine", "ls", "--json"])).unwrap();
    assert_eq!(machines, serde_json::json!([]));
}
