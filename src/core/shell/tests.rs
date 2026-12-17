use super::*;

#[test]
fn shell_ini_parses_defaults_users_and_clamps() {
    let def = parse_shell_ini(DEFAULT_SHELL_INI);
    assert_eq!(def, ShellConfig::default());
    assert_eq!(def.default_shell, "powershell");
    assert_eq!(def.max_workers, 5);
    assert!(!def.enabled);
    assert!(def.users.is_empty());

    let custom = parse_shell_ini(
        "shell_enabled=1\n\
         max_workers=99\n\
         default_shell=cmd\n\
         ssh_port=2222\n\
         user.myu=shell_keys/id_ed25519_myu\n\
         user.ai_read=\n",
    );
    assert!(custom.enabled);
    assert_eq!(custom.max_workers, 16);
    assert_eq!(custom.default_shell, "cmd");
    assert_eq!(custom.ssh_port, 2222);
    assert_eq!(custom.users.len(), 2);
    assert_eq!(custom.key_file_for_user("myu"), Some("shell_keys/id_ed25519_myu"));
    assert_eq!(custom.key_file_for_user("ai_read"), Some("shell_keys/id_ed25519_ai_read"));
}

#[test]
fn shell_ini_rejects_malformed_ssh_fields_and_allows_spaces_in_paths() {
    let bad = concat!(
        "ssh_host=-oProxyCommand=evil\n",
        "user.-bad=shell_keys/a\n",
        "user.bad user=shell_keys/b\n",
        "user.a@b@c=shell_keys/c\n",
        "user.a@-evil=shell_keys/d\n",
        "user.myu=has\x07bell\n",
        "known_hosts_file=bad\"quote\n",
    );
    let cfg = parse_shell_ini(bad);
    let def = ShellConfig::default();
    assert_eq!(cfg.ssh_host, def.ssh_host);
    assert!(cfg.users.is_empty());
    assert_eq!(cfg.known_hosts_file, def.known_hosts_file);

    let with_spaces = parse_shell_ini(
        "known_hosts_file=C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts\n\
         user.myu=C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_myu\n",
    );
    assert_eq!(
        with_spaces.known_hosts_file,
        "C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts"
    );
    assert_eq!(
        with_spaces.key_file_for_user("myu"),
        Some("C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_myu")
    );
}

#[test]
fn default_shell_ini_places_appended_users_under_mapping_comment() {
    let updated = apply_shell_users_to_ini(
        DEFAULT_SHELL_INI,
        &[ShellUserEntry {
            user: "myu".into(),
            host: "127.0.0.1".into(),
            port: 22,
            key_file: "shell_keys/id_ed25519_myu".into(),
            shell: Some("powershell".into()),
        }],
    );
    let lines: Vec<&str> = updated.lines().collect();
    let comment_idx = lines
        .iter()
        .position(|l| l.starts_with("# user.<user>@<host>:<port>="))
        .expect("mapping comment should exist at end of DEFAULT_SHELL_INI");
    assert_eq!(
        lines.get(comment_idx + 1).copied(),
        Some("user.myu@127.0.0.1:22=shell_keys/id_ed25519_myu|powershell")
    );
}

#[test]
fn apply_shell_users_to_ini_replaces_only_user_lines() {
    let base = "# comment\nshell_enabled=1\nuser.old=shell_keys/old\ndefault_shell=powershell\n";
    let updated = apply_shell_users_to_ini(
        base,
        &[
            ShellUserEntry::local_ssh("myu", "shell_keys/id_ed25519_myu"),
            ShellUserEntry {
                user: "ai_read".into(),
                host: "192.168.1.50".into(),
                port: 2222,
                key_file: "shell_keys/id_ed25519_ai_read_192_168_1_50_2222".into(),
                shell: Some("bash".into()),
            },
        ],
    );
    assert_eq!(
        updated,
        "# comment\nshell_enabled=1\nuser.myu@127.0.0.1:22=shell_keys/id_ed25519_myu\nuser.ai_read@192.168.1.50:2222=shell_keys/id_ed25519_ai_read_192_168_1_50_2222|bash\ndefault_shell=powershell\n"
    );
    let parsed = parse_shell_ini(&updated);
    assert_eq!(parsed.users.len(), 2);
    assert_eq!(parsed.key_file_for_user("old"), None);
}

#[test]
fn ssh_args_enforce_hardening_flags_and_quote_known_hosts() {
    let req = HelperRequest {
        mode: "remote".into(),
        host: "127.0.0.1".into(),
        port: 22,
        user: "myu".into(),
        key_file: "C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_myu".into(),
        known_hosts_file: "C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts".into(),
        shell: "powershell".into(),
        command: "Get-Date".into(),
        timeout_ms: 30_000,
        max_output_bytes: 65_536,
    };
    let args = build_ssh_args(&req);
    let f_pos = args.iter().position(|a| a == "-F").expect("-F flag");
    #[cfg(windows)]
    assert_eq!(args[f_pos + 1], "NUL");
    #[cfg(not(windows))]
    assert_eq!(args[f_pos + 1], "none");

    assert!(args.contains(&"-T".to_string()));
    assert!(args.contains(&"BatchMode=yes".to_string()));
    assert!(args.contains(&"IdentitiesOnly=yes".to_string()));
    assert!(args.contains(&"StrictHostKeyChecking=yes".to_string()));
    assert!(args.contains(&"ClearAllForwardings=yes".to_string()));
    assert!(args.contains(&"ForwardAgent=no".to_string()));
    assert!(args.contains(&"ForwardX11=no".to_string()));
    assert!(args.contains(&"PermitLocalCommand=no".to_string()));
    assert!(args.contains(
        &"UserKnownHostsFile=\"C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts\""
            .to_string()
    ));
    let dash_pos = args.iter().position(|a| a == "--").expect("-- separator");
    assert_eq!(args[dash_pos + 1], "myu@127.0.0.1");
    assert_eq!(
        args.last().unwrap(),
        "powershell.exe -NoLogo -NoProfile -NonInteractive -Command -"
    );
    assert!(!args.iter().any(|a| a.contains("Get-Date")));

    let mut pwsh_req = req.clone();
    pwsh_req.shell = "pwsh".into();
    assert_eq!(
        build_ssh_args(&pwsh_req).last().unwrap(),
        "pwsh.exe -NoLogo -NoProfile -NonInteractive -Command -"
    );

    let mut cmd_req = req.clone();
    cmd_req.shell = "cmd".into();
    assert_eq!(build_ssh_args(&cmd_req).last().unwrap(), "cmd.exe /Q /D");

    let mut bash_req = req.clone();
    bash_req.shell = "bash".into();
    assert_eq!(
        build_ssh_args(&bash_req).last().unwrap(),
        "bash --noprofile --norc -s"
    );

    let mut sh_req = req.clone();
    sh_req.shell = "sh".into();
    assert_eq!(build_ssh_args(&sh_req).last().unwrap(), "sh -s");
}

#[test]
fn shell_ini_accepts_bash_and_sh_and_payload_normalizes_crlf() {
    let bash_cfg = parse_shell_ini("default_shell=bash\n");
    assert_eq!(bash_cfg.default_shell, "bash");

    let sh_cfg = parse_shell_ini("default_shell=SH\n");
    assert_eq!(sh_cfg.default_shell, "sh");

    let bad_cfg = parse_shell_ini("default_shell=zsh\n");
    assert_eq!(bad_cfg.default_shell, "powershell");

    assert_eq!(
        build_shell_stdin_payload("bash", "echo a\r\necho b"),
        "echo a\necho b\n"
    );
    assert_eq!(
        build_shell_stdin_payload("sh", "exit 7\r\n"),
        "exit 7\n\n"
    );
    assert_eq!(
        build_shell_stdin_payload("cmd", "ver"),
        "ver\r\nexit %ERRORLEVEL%\r\n"
    );
    assert!(build_shell_stdin_payload("powershell", "Get-Date")
        .starts_with("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n"));
}

#[test]
fn shell_caller_authorization_enforces_bearer_and_shell_user() {
    // 1. 鍵 + 有効な shell_user → 許可
    let ok = authorize_shell_caller(
        true,
        ShellCallerKind::Bearer {
            token_id: "t1",
            name: "agy",
            shell_user: Some("myu"),
        },
    );
    assert_eq!(ok, Ok(("t1".into(), "agy".into(), "myu".into())));

    // 2. Bearer + shell_user なし → 拒否
    let no_user = authorize_shell_caller(
        true,
        ShellCallerKind::Bearer {
            token_id: "t2",
            name: "viewer",
            shell_user: None,
        },
    );
    assert!(no_user.is_err());

    // 3. Bearer + 不正トークンの shell_user → 拒否
    let bad_user = authorize_shell_caller(
        true,
        ShellCallerKind::Bearer {
            token_id: "t3",
            name: "bad",
            shell_user: Some("-oProxyCommand=evil"),
        },
    );
    assert!(bad_user.is_err());

    // 4. 標準口 Key 認証 → 拒否
    let key_caller = authorize_shell_caller(true, ShellCallerKind::Key);
    assert!(key_caller.is_err());

    // 5. リモート形式 (user@host:port / IPv6) と local の割り当てが通る (#25 回帰テスト)
    let (_, _, t_remote) = authorize_shell_caller(
        true,
        ShellCallerKind::Bearer {
            token_id: "tok1",
            name: "myu-rc4",
            shell_user: Some("myu@127.0.0.1:22"),
        },
    )
    .unwrap();
    assert_eq!(t_remote, "myu@127.0.0.1:22");
    let (_, _, t_v6) = authorize_shell_caller(
        true,
        ShellCallerKind::Bearer {
            token_id: "tok1",
            name: "myu-rc4",
            shell_user: Some("myu@[::1]:2222"),
        },
    )
    .unwrap();
    assert_eq!(t_v6, "myu@[::1]:2222");
    let (_, _, t_local) = authorize_shell_caller(
        true,
        ShellCallerKind::Bearer {
            token_id: "tok1",
            name: "myu-rc4",
            shell_user: Some("local"),
        },
    )
    .unwrap();
    assert_eq!(t_local, "local");
}

#[test]
fn format_stderr_head_cleans_and_truncates_utf8() {
    assert_eq!(format_stderr_head("   \r\n\t ", 512), None);
    assert_eq!(
        format_stderr_head("line1\r\n  line2\x07\nline3", 512),
        Some("line1 line2 line3".into())
    );
    assert_eq!(
        format_stderr_head("あいうえおかきく", 6),
        Some("あいう...".into())
    );
}

#[test]
fn parse_known_hosts_fingerprint_extracts_and_normalizes_sha256() {
    let sample = "3072 SHA256:zzzzzz999999 127.0.0.1 (RSA)\n256 SHA256:abcdef123456 127.0.0.1 (ED25519)\n256 SHA256:abcdef123456 127.0.0.1 (ED25519)\n";
    assert_eq!(
        parse_known_hosts_fingerprint(sample),
        Some("SHA256:abcdef123456 (ED25519) / SHA256:zzzzzz999999 (RSA)".into())
    );
    assert_eq!(parse_known_hosts_fingerprint(""), None);
}

#[test]
fn whoami_sid_and_strict_icacls_verification() {
    let who = "\"DESKTOP\\myu\",\"S-1-5-21-1234567890-111111111-222222222-1001\"\r\n";
    assert_eq!(
        parse_whoami_user_sid(who),
        Some("S-1-5-21-1234567890-111111111-222222222-1001".into())
    );
    assert_eq!(parse_whoami_user_sid("garbage"), None);

    let target = "C:\\Users\\auto\\AppData\\Local\\TouchCursor\\shell_keys";
    let ok_acl = format!(
        "{} NT AUTHORITY\\SYSTEM:(F)\r\n            DESKTOP\\auto:(F)\r\n\r\n1 個のファイルが正常に処理されました\r\n",
        target
    );
    assert!(verify_strict_icacls_output(&ok_acl, target).is_ok());

    let spaced_target = "C:\\Users\\John Doe\\AppData\\Local\\TouchCursor\\shell_keys\\id_ed25519_myu";
    let spaced_ok = format!(
        "{} NT AUTHORITY\\SYSTEM:(F)\r\n            DESKTOP\\John Doe:(F)\r\n",
        spaced_target
    );
    assert!(verify_strict_icacls_output(&spaced_ok, spaced_target).is_ok());

    let extra_acl = format!(
        "{} DESKTOP\\auto:(F)\r\n            NT AUTHORITY\\SYSTEM:(F)\r\n            DESKTOP\\other:(R)\r\n",
        target
    );
    assert!(verify_strict_icacls_output(&extra_acl, target).is_err());

    // resolve_exe_relative("shell_keys/id_ed25519_myu.new") のように / と \ が混在しても一致すること
    let mixed_target = "C:\\Users\\auto\\AppData\\Local\\TouchCursor\\shell_keys/id_ed25519_myu.new";
    let mixed_ok = "C:\\Users\\auto\\AppData\\Local\\TouchCursor\\shell_keys\\id_ed25519_myu.new NT AUTHORITY\\SYSTEM:(F)\r\n            DESKTOP\\users_ops:(F)\r\n";
    assert!(verify_strict_icacls_output(mixed_ok, mixed_target).is_ok());

    let broad_acl = format!(
        "{} BUILTIN\\Users:(RX)\r\n            NT AUTHORITY\\SYSTEM:(F)\r\n",
        target
    );
    assert!(verify_strict_icacls_output(&broad_acl, target).is_err());
}

#[test]
fn truncate_output_respects_utf8_and_total_cap() {
    let out = "あいうえお".as_bytes(); // 15 bytes
    let err = b"12345"; // 5 bytes
    let (s_out, s_err, trunc) = truncate_output(out, err, 10);
    assert!(trunc);
    assert_eq!(s_out, "あいう"); // 9 bytes, valid UTF-8
    assert_eq!(s_err, "1"); // remaining 1 byte
}

#[test]
fn job_buffer_enforces_ownership_eviction_and_ttl() {
    let mut buf = JobBuffer::new(2, 60);
    buf.insert_running("j1".into(), "keyA".into(), "myu".into(), 100);
    buf.finish_with_response(
        "j1",
        HelperResponse {
            exit_code: 0,
            stdout: "ok".into(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
            error: None,
        },
        105,
    );
    assert!(buf.get_owned("j1", "keyB", 110).is_none());
    let owned = buf.get_owned("j1", "keyA", 110).unwrap();
    assert_eq!(owned.shell_user, "myu");
    assert_eq!(owned.to_json()["shell_user"], "myu");

    buf.insert_running("j2".into(), "keyA".into(), "ai_read".into(), 110);
    buf.insert_running("j3".into(), "keyA".into(), "ai_read".into(), 115);
    assert!(buf.get_owned("j1", "keyA", 115).is_none());
    assert!(buf.get_owned("j2", "keyA", 115).is_some());

    buf.finish_with_response(
        "j2",
        HelperResponse {
            exit_code: 0,
            stdout: "done".into(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
            error: None,
        },
        120,
    );
    assert!(buf.get_owned("j2", "keyA", 180).is_none());
    assert!(buf.get_owned("j3", "keyA", 180).is_some());

    buf.insert_running("j4".into(), "keyA".into(), "ai_read".into(), 200);
    buf.finish_with_response(
        "j4",
        HelperResponse {
            exit_code: 0,
            stdout: "ok".into(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
            error: None,
        },
        205,
    );
    assert!(!buf.mark_cancelled("j4", 210));
    assert_eq!(
        buf.get_owned("j4", "keyA", 210).unwrap().status,
        JobStatus::Completed
    );
}

#[test]
fn remote_target_parse_and_backward_compat() {
    assert_eq!(
        parse_remote_target_input("myu", "127.0.0.1", 22),
        Some(("myu".into(), "127.0.0.1".into(), 22))
    );
    assert_eq!(
        parse_remote_target_input("myu@192.168.1.10", "127.0.0.1", 22),
        Some(("myu".into(), "192.168.1.10".into(), 22))
    );
    assert_eq!(
        parse_remote_target_input("myu@192.168.1.10:2222", "127.0.0.1", 22),
        Some(("myu".into(), "192.168.1.10".into(), 2222))
    );
    assert_eq!(
        parse_remote_target_input("myu@[::1]:2222", "127.0.0.1", 22),
        Some(("myu".into(), "::1".into(), 2222))
    );
    assert_eq!(parse_remote_target_input("-evil@127.0.0.1:22", "127.0.0.1", 22), None);
    assert_eq!(parse_remote_target_input("myu@-evil:22", "127.0.0.1", 22), None);
    assert_eq!(parse_remote_target_input("myu@host:0", "127.0.0.1", 22), None);

    let cfg = parse_shell_ini(
        "user.legacy=shell_keys/id_ed25519_legacy\n\
         ssh_host=10.0.0.5\n\
         ssh_port=2200\n\
         local_shell=cmd\n\
         user.wsl@127.0.0.1:2222=shell_keys/id_ed25519_wsl|bash\n",
    );
    assert_eq!(cfg.local_shell, "cmd");
    let legacy = cfg.find_target("legacy").expect("legacy lookup works");
    assert_eq!(legacy.host, "10.0.0.5");
    assert_eq!(legacy.port, 2200);
    assert_eq!(legacy.effective_shell(&cfg.default_shell), "powershell");
    let wsl = cfg.find_target("wsl@127.0.0.1:2222").expect("new target lookup");
    assert_eq!(wsl.effective_shell(&cfg.default_shell), "bash");
}

#[test]
fn known_hosts_merge_preserves_other_hosts_and_replaces_target() {
    let existing = "\
127.0.0.1 ssh-ed25519 AAAA_OLD_LOCAL
[192.168.1.10]:2222 ssh-ed25519 AAAA_REMOTE_KEEP
";
    assert!(known_hosts_has_host(existing, "127.0.0.1", 22));
    assert!(known_hosts_has_host(existing, "192.168.1.10", 2222));
    assert!(!known_hosts_has_host(existing, "192.168.1.10", 22));

    let merged = merge_known_hosts_for_host(
        existing,
        "127.0.0.1",
        22,
        &["127.0.0.1 ssh-ed25519 AAAA_NEW_LOCAL"],
    );
    assert!(merged.contains("[192.168.1.10]:2222 ssh-ed25519 AAAA_REMOTE_KEEP"));
    assert!(merged.contains("127.0.0.1 ssh-ed25519 AAAA_NEW_LOCAL"));
    assert!(!merged.contains("AAAA_OLD_LOCAL"));
}

#[test]
fn local_target_authorization_and_helper_request() {
    let ok = authorize_shell_caller(
        true,
        ShellCallerKind::Bearer {
            token_id: "t1",
            name: "local-agent",
            shell_user: Some(LOCAL_TARGET),
        },
    );
    assert_eq!(ok.unwrap().2, "local");

    let ok_remote = authorize_shell_caller(
        true,
        ShellCallerKind::Bearer {
            token_id: "t2",
            name: "wsl-agent",
            shell_user: Some("myu@127.0.0.1:2222"),
        },
    );
    assert_eq!(ok_remote.unwrap().2, "myu@127.0.0.1:2222");

    let req = HelperRequest {
        mode: "local".into(),
        host: String::new(),
        port: 0,
        user: String::new(),
        key_file: String::new(),
        known_hosts_file: String::new(),
        shell: "powershell".into(),
        command: "whoami".into(),
        timeout_ms: 5000,
        max_output_bytes: 4096,
    };
    let parsed = HelperRequest::from_json_str(&req.to_json_string()).unwrap();
    assert!(parsed.is_local());
    assert_eq!(parsed.shell, "powershell");

    let bad = HelperRequest::from_json_str(r#"{"mode":"local","shell":"bash","command":"id"}"#);
    assert!(bad.is_err());

    let (exe, args) = build_local_shell_args("cmd");
    assert_eq!(exe, "cmd.exe");
    assert_eq!(args, vec!["/Q", "/D"]);
}

#[test]
fn known_hosts_merge_handles_comma_hosts_and_ipv6() {
    let existing = "127.0.0.1,localhost ssh-ed25519 AAAA_SHARED
[::1]:2222 ssh-ed25519 AAAA_V6_OLD
";
    let m1 = merge_known_hosts_for_host(
        existing,
        "127.0.0.1",
        22,
        &["127.0.0.1 ssh-ed25519 AAAA_NEW"],
    );
    assert!(m1.contains("localhost ssh-ed25519 AAAA_SHARED"));
    assert!(m1.contains("127.0.0.1 ssh-ed25519 AAAA_NEW"));
    assert!(m1.contains("[::1]:2222 ssh-ed25519 AAAA_V6_OLD"));

    let m2 = merge_known_hosts_for_host(
        &m1,
        "::1",
        2222,
        &["[::1]:2222 ssh-ed25519 AAAA_V6_NEW"],
    );
    assert!(m2.contains("[::1]:2222 ssh-ed25519 AAAA_V6_NEW"));
    assert!(!m2.contains("AAAA_V6_OLD"));
}

#[test]
fn unescape_octal_bytes_restores_cp932_and_preserves_ascii() {
    // CP932 "その" = 0x82 0xBB 0x82 0xCC = octal 202 273 202 314
    let raw = br"getaddrinfo host.local: \202\273\202\314";
    let dec = unescape_octal_bytes(raw);
    assert_eq!(&dec[..24], b"getaddrinfo host.local: ");
    assert_eq!(&dec[24..], &[0x82, 0xBB, 0x82, 0xCC]);

    // ASCII 領域 (@ 等) や通常のパスはそのまま保持する
    let path = br"C:\100\test\077\file";
    assert_eq!(unescape_octal_bytes(path), path);

    // 連続バックスラッシュ直後の数字は UNC/パス等とみなして誤変換しない
    assert_eq!(unescape_octal_bytes(br"\\202\share"), br"\\202\share");

    // 末尾が途中で切れてもパニックしない
    assert_eq!(unescape_octal_bytes(br"abc\20"), br"abc\20");
}

#[test]
fn token_name_validation_and_display_formatting() {
    assert!(validate_token_name("myu").is_ok());
    assert!(validate_token_name("myu-rc5").is_ok());
    assert!(validate_token_name("   ").is_err());
    assert!(validate_token_name("myu [local]").is_err());
    assert!(validate_token_name("myu[").is_err());
    assert!(validate_token_name("myu]").is_err());

    assert_eq!(sanitize_token_name_brackets("agent [1]"), "agent _1_");
    assert_eq!(sanitize_token_name_brackets("   "), "oauth");

    assert_eq!(format_token_display_name("myu", None), "myu");
    assert_eq!(format_token_display_name("myu", Some("")), "myu");
    assert_eq!(format_token_display_name("myu", Some("local")), "myu [ローカル]");
    assert_eq!(format_token_display_name("myu", Some(" local ")), "myu [ローカル]");
    assert_eq!(
        format_token_display_name("myu", Some("myu@127.0.0.1:22")),
        "myu [myu@127.0.0.1:22]"
    );
    assert_eq!(format_token_display_name("", Some("local")), "(無名) [ローカル]");
    // 不正な割り当て先文字列は認可側と同じく未割り当て扱いにする
    assert_eq!(format_token_display_name("myu", Some("-bad")), "myu");
}

#[test]
fn test_failure_inline_formats_and_truncates() {
    assert_eq!(format_test_failure_inline("", 40), "失敗（ログ参照）");
    assert_eq!(format_test_failure_inline("  
 ", 40), "失敗（ログ参照）");
    assert_eq!(
        format_test_failure_inline("exit=255 : Permission denied
(publickey)", 60),
        "失敗: exit=255 : Permission denied (publickey)（ログ参照）"
    );
    let cut = format_test_failure_inline("あいうえおかきくけこ", 5);
    assert_eq!(cut, "失敗: あいうえお…（ログ参照）");
}

#[test]
fn exec_tool_description_includes_shell_and_hides_remote_host() {
    let loc = build_exec_tool_description(true, "powershell");
    assert!(loc.contains("locally on this host PC via PowerShell"));
    assert!(!loc.contains("over SSH"));

    let rem = build_exec_tool_description(false, "bash");
    assert!(rem.contains("on the remote target over SSH via bash"));
    assert!(!rem.contains('@'));

    let cmd = build_exec_tool_description(true, "cmd");
    assert!(cmd.contains("via cmd.exe"));
}

#[test]
fn master_switch_off_refuses_even_bound_bearer_token() {
    let denied = authorize_shell_caller(
        false,
        ShellCallerKind::Bearer {
            token_id: "t1",
            name: "myu",
            shell_user: Some("local"),
        },
    );
    assert!(denied.is_err());
    assert!(denied.unwrap_err().contains("disabled"));

    let denied_remote = authorize_shell_caller(
        false,
        ShellCallerKind::Bearer {
            token_id: "t2",
            name: "myu",
            shell_user: Some("myu@127.0.0.1:22"),
        },
    );
    assert!(denied_remote.is_err());

    // DEFAULT_SHELL_INI は fail-closed (shell_enabled=0)
    let def_cfg = parse_shell_ini(DEFAULT_SHELL_INI);
    assert!(!def_cfg.enabled);
}

#[test]
fn validate_selected_private_key_path_rejects_pub_and_bad_chars() {
    assert!(validate_selected_private_key_path(r"C:\Users\myu\.ssh\id_ed25519").is_ok());
    assert!(validate_selected_private_key_path("shell_keys/id_ed25519_myu").is_ok());
    assert!(validate_selected_private_key_path(r"C:\Users\myu\.ssh\id_ed25519.pub").is_err());
    assert!(validate_selected_private_key_path(r"C:\Users\myu\.ssh\ID_RSA.PUB").is_err());
    assert!(validate_selected_private_key_path("bad|path").is_err());
    assert!(validate_selected_private_key_path("bad\npath").is_err());
    assert!(validate_selected_private_key_path("").is_err());
}

#[test]
fn extract_openssh_pubkey_line_parses_valid_and_rejects_noise() {
    let sample = "# comment\n\nssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey user@host\n";
    assert_eq!(
        extract_openssh_pubkey_line(sample).as_deref(),
        Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey user@host")
    );
    assert_eq!(
        extract_openssh_pubkey_line("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey").as_deref(),
        Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey")
    );
    assert!(extract_openssh_pubkey_line("Enter passphrase:").is_none());
    assert!(extract_openssh_pubkey_line("ssh-ed25519").is_none());
    assert!(extract_openssh_pubkey_line("").is_none());
}

#[test]
fn build_ssh_hostkey_fetch_args_sets_compat_kex_and_no_auth() {
    let args = build_ssh_hostkey_fetch_args("192.168.1.50", 2222, "pi", r"C:\tmp\kh.tmp");
    assert!(args.contains(&"StrictHostKeyChecking=accept-new".to_string()));
    assert!(args.contains(&"HostKeyAlgorithms=ssh-ed25519".to_string()));
    assert!(args.contains(&format!("KexAlgorithms={}", COMPAT_KEX_ALGORITHMS)));
    assert!(args.contains(&"PreferredAuthentications=none".to_string()));
    assert!(args.contains(&"GlobalKnownHostsFile=none".to_string()));
    assert!(args.contains(&"BatchMode=yes".to_string()));
    assert!(args.contains(&"2222".to_string()));
    assert_eq!(args.last().map(String::as_str), Some("pi@192.168.1.50"));
}
