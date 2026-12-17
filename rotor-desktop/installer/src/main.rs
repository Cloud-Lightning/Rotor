#![windows_subsystem = "windows"]

use std::env;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const PAYLOAD: &[u8] = include_bytes!("../../release/Rotor-v1.0.0-win64-portable.exe");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MB_OK: u32 = 0x0000_0000;
const MB_YESNO: u32 = 0x0000_0004;
const MB_ICONERROR: u32 = 0x0000_0010;
const MB_ICONQUESTION: u32 = 0x0000_0020;
const MB_ICONINFO: u32 = 0x0000_0040;
const IDYES: i32 = 6;

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, utype: u32) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn msgbox(title: &str, text: &str, flags: u32) -> i32 {
    let t = to_wide(title);
    let m = to_wide(text);
    unsafe { MessageBoxW(0, m.as_ptr(), t.as_ptr(), flags) }
}

fn install_dir() -> PathBuf {
    let base = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("Programs").join("Rotor")
}

fn desktop_lnk() -> Option<PathBuf> {
    env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Desktop").join("Rotor.lnk"))
}

fn startmenu_lnk() -> Option<PathBuf> {
    env::var_os("APPDATA").map(|p| {
        PathBuf::from(p)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Rotor.lnk")
    })
}

fn run_hidden(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("{program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {status}"))
    }
}

fn create_shortcut(lnk: &Path, target: &Path, workdir: &Path) -> Result<(), String> {
    if let Some(parent) = lnk.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{}'); \
         $s.TargetPath = '{}'; \
         $s.WorkingDirectory = '{}'; \
         $s.IconLocation = '{},0'; \
         $s.Description = 'Rotor 无线串口与 CAN-FD 调试工作台'; \
         $s.Save()",
        lnk.display().to_string().replace('\'', "''"),
        target.display().to_string().replace('\'', "''"),
        workdir.display().to_string().replace('\'', "''"),
        target.display().to_string().replace('\'', "''"),
    );
    run_hidden(
        "powershell",
        &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script],
    )
}

fn register_uninstall(dir: &Path, exe: &Path, uninstall_cmd: &Path) -> Result<(), String> {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Rotor";
    let icon = format!("{},0", exe.display());
    let ustr = format!("cmd /c \"{}\"", uninstall_cmd.display());
    let dir_s = dir.display().to_string();
    for (name, val) in [
        ("DisplayName", "Rotor (v1.0.0)"),
        ("DisplayVersion", "1.0.0"),
        ("Publisher", "Cloud-Lightning"),
        ("DisplayIcon", &icon),
        ("InstallLocation", &dir_s),
        ("UninstallString", &ustr),
    ] {
        run_hidden("reg", &["add", key, "/v", name, "/t", "REG_SZ", "/d", val, "/f"])?;
    }
    Ok(())
}

fn do_install(silent: bool) -> Result<PathBuf, String> {
    let dir = install_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建安装目录失败: {e}"))?;

    let exe = dir.join("Rotor.exe");
    fs::write(&exe, PAYLOAD).map_err(|e| format!("写入 Rotor.exe 失败 (若程序正在运行请先关闭): {e}"))?;

    let uninstall_cmd = dir.join("uninstall.cmd");
    let desktop_path = desktop_lnk()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let start_path = startmenu_lnk()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let cmd_body = format!(
        "@echo off\r\n\
         taskkill /IM Rotor.exe /F >nul 2>&1\r\n\
         if exist \"{}\" del /F /Q \"{}\"\r\n\
         if exist \"{}\" del /F /Q \"{}\"\r\n\
         reg delete \"HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Rotor\" /f >nul 2>&1\r\n\
         rmdir /S /Q \"{}\"\r\n",
        desktop_path, desktop_path, start_path, start_path, dir.display()
    );
    fs::write(&uninstall_cmd, cmd_body).map_err(|e| format!("写入卸载脚本失败: {e}"))?;

    if let Some(lnk) = desktop_lnk() {
        create_shortcut(&lnk, &exe, &dir)?;
    }
    if let Some(lnk) = startmenu_lnk() {
        create_shortcut(&lnk, &exe, &dir)?;
    }
    register_uninstall(&dir, &exe, &uninstall_cmd)?;

    if !silent {
        let ans = msgbox(
            "Rotor v1.0.0 安装完成",
            &format!(
                "已成功安装到：\n{}\n\n已创建桌面与开始菜单快捷方式。\n是否立即启动 Rotor？",
                dir.display()
            ),
            MB_YESNO | MB_ICONINFO,
        );
        if ans == IDYES {
            let _ = Command::new(&exe).current_dir(&dir).spawn();
        }
    }
    Ok(exe)
}

fn do_uninstall(silent: bool) -> Result<(), String> {
    let dir = install_dir();
    let _ = run_hidden("taskkill", &["/IM", "Rotor.exe", "/F"]);
    if let Some(lnk) = desktop_lnk() {
        let _ = fs::remove_file(lnk);
    }
    if let Some(lnk) = startmenu_lnk() {
        let _ = fs::remove_file(lnk);
    }
    let _ = run_hidden(
        "reg",
        &[
            "delete",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Rotor",
            "/f",
        ],
    );
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("清理安装目录失败: {e}"))?;
    }
    if !silent {
        msgbox("Rotor 卸载完成", "已移除 Rotor 程序、快捷方式及安装记录。", MB_OK | MB_ICONINFO);
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let silent = args.iter().any(|a| a.eq_ignore_ascii_case("--silent") || a == "/S");
    let uninstall = args.iter().any(|a| a.eq_ignore_ascii_case("--uninstall"));

    if uninstall {
        if let Err(e) = do_uninstall(silent) {
            if !silent {
                msgbox("Rotor 卸载失败", &e, MB_OK | MB_ICONERROR);
            }
            std::process::exit(1);
        }
        return;
    }

    if !silent {
        let dir = install_dir();
        let ans = msgbox(
            "Rotor v1.0.0 安装向导",
            &format!(
                "即将安装 Rotor 无线串口与 CAN-FD 调试工作台 (v1.0.0)。\n\n\
                 安装目录：{}\n\
                 将自动创建桌面快捷方式、开始菜单入口并支持在系统设置中卸载。\n\n\
                 是否继续安装？",
                dir.display()
            ),
            MB_YESNO | MB_ICONQUESTION,
        );
        if ans != IDYES {
            return;
        }
    }

    if let Err(e) = do_install(silent) {
        if !silent {
            msgbox("Rotor 安装失败", &e, MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}
