# Source from an interactive Bash running in Rex, after setting up the prompt.
[[ $- == *i* && ( -n ${REX_BLOCK-} || ${TERM_PROGRAM-} == rex || ${TERM-} == xterm-rex ) ]] || return 0
(( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )) || return 0
declare -F __rex_bash_prompt >/dev/null && return 0
[[ ${PS1-} == *']133;'* || ${PROMPT_COMMAND[*]-} == *']133;'* ]] && return 0

__rex_bash_return_status() { return "$1"; }

__rex_bash_prompt() {
    local __rex_rc=${1-$?} __rex_template=${PS1-} __rex_text __rex_first __rex_last
    # shellcheck disable=SC2016
    local __rex_placeholder='${__rex_bash_display}' __rex_output='\e]133;C\a'
    local __rex_prompt=$'\001\e]133;P;k=i\a\002' __rex_input=$'\001\e]133;B\a\002'
    if [[ $__rex_template == "${__rex_bash_installed_prompt-}" && -v __rex_bash_template ]]; then
        __rex_template=$__rex_bash_template
    elif [[ $__rex_template == *"$__rex_placeholder"* ]]; then
        # Tools can prepend or append to the previous PS1.
        __rex_template=${__rex_template//"$__rex_placeholder"/"${__rex_bash_template-}"}
    fi

    # A simple single-line prompt stays in Bash's hands, including Readline's
    # cursor bookkeeping. A theme, directory or date escape can produce hard
    # newlines; expand those prompts once to locate their last logical line.
    case $__rex_template in
        *'$'*|*'`'*|*$'\n'*|*\\[nwWD0-7]*)
            __rex_bash_return_status "$__rex_rc"
            __rex_text=${__rex_template@P}
            __rex_bash_display=$__rex_text
            if [[ $__rex_text == *$'\n'* && $__rex_text != *$'\e]133;'* ]]; then
                __rex_first=${__rex_text%$'\n'*}$'\n'
                __rex_last=${__rex_text##*$'\n'}
                __rex_bash_display=$__rex_first$__rex_prompt$__rex_input$__rex_last
            fi
            __rex_bash_template=$__rex_template
            if shopt -q promptvars || [[ -o posix ]]; then
                # Interpolate the already-rendered value as literal text.
                PS1=$__rex_placeholder
            else
                PS1=${__rex_bash_display//\\/\\\\}
            fi
            __rex_bash_installed_prompt=$PS1
            ;;
        *)
            __rex_text=$__rex_template
            PS1=$__rex_template
            unset __rex_bash_installed_prompt __rex_bash_template
            ;;
    esac
    if [[ $__rex_text == *$'\e]133;'* || $__rex_template == *']133;'* ]]; then
        # A theme that starts emitting its own marks takes ownership.
        if [[ ${__rex_bash_added_output-} && ${PS0-} == "$__rex_output"* ]]; then
            PS0=${PS0#"$__rex_output"}
            unset __rex_bash_added_output
        fi
    else
        if [[ ${PS0-} != *']133;C'* ]]; then
            PS0=$__rex_output${PS0-}
            __rex_bash_added_output=1
        fi
        # Emit both outside Readline. A trailing invisible mark in PS1 can
        # make Bash backspace into the prompt when a narrow pane widens.
        builtin printf '\e]133;A;redraw=1\a\e]133;B\a' >&2
    fi
    return "$__rex_rc"
}

if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
    # Bash runs each array entry with the original command's exit status.
    # A conditional preserves that status without firing the user's ERR trap.
    PROMPT_COMMAND+=('__rex_bash_prompt && :')
else
    __rex_bash_save_status() {
        __rex_bash_status=$?
        return "$__rex_bash_status"
    }
    # shellcheck disable=SC2178
    PROMPT_COMMAND=$'__rex_bash_save_status && :\n'${PROMPT_COMMAND-}$'\n__rex_bash_prompt "$__rex_bash_status" && :'
fi
