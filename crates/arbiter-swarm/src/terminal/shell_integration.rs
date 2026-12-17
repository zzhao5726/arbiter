use std::path::{Path, PathBuf};

use super::ResolvedLaunch;

const OSC_POSIX: &str = r#"
__arbiter_cwd() {
    local LC_ALL=C byte i escaped=''
    for ((i=0; i<${#PWD}; i++)); do
        byte="${PWD:$i:1}"
        case "$byte" in
            [a-zA-Z0-9/_.~-]) escaped+="$byte" ;;
            *) escaped+="$(printf '%%%02X' "'$byte")" ;;
        esac
    done
    printf '\033]7;file://%s\007' "$escaped"
}
"#;

const ZSH_PROXY: &str = r#"
__arbiter_proxy_dir=$ZDOTDIR
if [[ ${ARBITER_USER_ZDOTDIR+x} ]]; then
    ZDOTDIR=$ARBITER_USER_ZDOTDIR
else
    unset ZDOTDIR
fi
if [[ -r "${ZDOTDIR:-$HOME}/__RC__" ]]; then
    source "${ZDOTDIR:-$HOME}/__RC__"
fi
"#;

const ZSH_NEXT: &str = r#"
if [[ ${ZDOTDIR+x} ]]; then
    export ARBITER_USER_ZDOTDIR=$ZDOTDIR
else
    unset ARBITER_USER_ZDOTDIR
fi
export ZDOTDIR=$__arbiter_proxy_dir
unset __arbiter_proxy_dir
"#;

const ZSH_HOOK: &str = r#"
unset __arbiter_proxy_dir ARBITER_USER_ZDOTDIR
autoload -Uz add-zsh-hook
__arbiter_precmd() {
    local status_code=$?
    if [[ -n $__arbiter_command_running ]]; then
        printf '\033]133;D;%s\007' "$status_code"
        unset __arbiter_command_running
    fi
    __arbiter_cwd
    printf '\033]133;A\007'
}
__arbiter_preexec() {
    __arbiter_command_running=1
    printf '\033]133;B\007\033]133;C\007'
}
add-zsh-hook precmd __arbiter_precmd
add-zsh-hook preexec __arbiter_preexec
"#;

const BASH_HOOK: &str = r#"
[[ -r ~/.bashrc ]] && source ~/.bashrc
__arbiter_prompt() {
    local status_code=$?
    if [[ -n $__arbiter_command_running ]]; then
        printf '\033]133;D;%s\007' "$status_code"
    fi
    __arbiter_cwd
    printf '\033]133;A\007'
    __arbiter_command_running=
    return "$status_code"
}
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
    PROMPT_COMMAND=(__arbiter_prompt "${PROMPT_COMMAND[@]}")
else
    PROMPT_COMMAND="__arbiter_prompt${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
fi
__arbiter_start_command() {
    case "$BASH_COMMAND" in __arbiter_prompt|__arbiter_*) return ;; esac
    if [[ -z $__arbiter_command_running ]]; then
        __arbiter_command_running=1
        printf '\033]133;B\007\033]133;C\007'
    fi
}
if [[ -z $(trap -p DEBUG) ]]; then
    trap '__arbiter_start_command' DEBUG
fi
"#;

const FISH_HOOK: &str = r#"
function __arbiter_prompt --on-event fish_prompt
    printf '\e]7;file://%s\a' (string escape --style=url -- "$PWD" | string replace -a %2F /)
    printf '\e]133;A\a'
end
function __arbiter_preexec --on-event fish_preexec
    printf '\e]133;B\a\e]133;C\a'
end
function __arbiter_postexec --on-event fish_postexec
    printf '\e]133;D;%s\a' $status
end
"#;

/// 包装用户正常启动的交互 Shell，脚本只存放在 Arbiter 的受管缓存。
pub(super) fn apply(launch: &mut ResolvedLaunch) -> anyhow::Result<()> {
    let shell = Path::new(&launch.bin)
        .file_name()
        .and_then(|name| name.to_str());
    let cache = launch
        .env
        .get("ARBITER_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(arbiter_workspace::arbiter_home)
        .join("cache/shell-integration-v1");
    let write = |path: &Path, content: &str| {
        if std::fs::read(path).is_ok_and(|old| old == content.as_bytes()) {
            return Ok(());
        }
        std::fs::create_dir_all(&cache)?;
        arbiter_workspace::atomic_write_bytes(path, content.as_bytes(), true)
    };

    match shell {
        Some("zsh")
            if launch.args.iter().all(|arg| {
                matches!(
                    arg.as_str(),
                    "-i" | "-l" | "-il" | "-li" | "--interactive" | "--login"
                )
            }) =>
        {
            for rc in [".zshenv", ".zprofile", ".zshrc"] {
                let proxy = ZSH_PROXY.replace("__RC__", rc);
                let body = if rc == ".zshrc" {
                    format!("{proxy}{OSC_POSIX}{ZSH_HOOK}")
                } else {
                    format!("{proxy}{ZSH_NEXT}")
                };
                write(&cache.join(rc), &body)?;
            }
            if let Some(original) = launch
                .env
                .get("ZDOTDIR")
                .cloned()
                .or_else(|| std::env::var("ZDOTDIR").ok())
            {
                launch.env.insert("ARBITER_USER_ZDOTDIR".into(), original);
            }
            launch
                .env
                .insert("ZDOTDIR".into(), cache.to_string_lossy().into_owned());
        }
        Some("bash") if launch.args.iter().all(|arg| arg == "-i") => {
            let path = cache.join("bashrc");
            write(&path, &format!("{OSC_POSIX}{BASH_HOOK}"))?;
            launch.args.splice(
                ..0,
                ["--rcfile".into(), path.to_string_lossy().into_owned()],
            );
        }
        Some("fish")
            if launch
                .args
                .iter()
                .all(|arg| matches!(arg.as_str(), "-i" | "-l" | "--interactive" | "--login")) =>
        {
            launch.args.extend(["-C".into(), FISH_HOOK.into()]);
        }
        _ => {}
    }
    Ok(())
}
