_accordcode() {
    local cur=${COMP_WORDS[COMP_CWORD]} prev=${COMP_WORDS[COMP_CWORD-1]} choices
    COMPREPLY=()
    if (( COMP_CWORD == 1 )); then
        choices='agent resume tasks connections claude '
    elif [[ ${COMP_WORDS[1]} == tasks ]]; then
        if (( COMP_CWORD == 2 )); then
            COMPREPLY=( $(compgen -W 'list logs attach queue stop resume clean --help --storage' -- "$cur") )
        elif [[ $prev == --storage ]]; then
            compopt -o dirnames
        elif [[ $cur == -* ]]; then
            COMPREPLY=( $(compgen -W '--storage' -- "$cur") )
        fi
        return
    elif [[ ${COMP_WORDS[1]} == connections || ${COMP_WORDS[1]} == claude ]]; then
        if (( COMP_CWORD == 2 )); then
            compopt -o dirnames
        elif (( COMP_CWORD == 3 )) && [[ ${COMP_WORDS[1]} == connections ]]; then
            COMPREPLY=( $(compgen -W 'list add edit rekey delete activate model check test retry-cleanup backup restore' -- "$cur") )
        elif (( COMP_CWORD == 4 )) && [[ ${COMP_WORDS[3]} == backup || ${COMP_WORDS[3]} == restore ]]; then
            COMPREPLY=( $(compgen -f -- "$cur") )
            compopt -o filenames
        fi
        return
    fi
    case "$prev" in
        --cwd|--storage|--add-dir) compopt -o dirnames; return ;;
        --sandbox) choices='read-only workspace-write' ;;
        --permission-mode) choices='auto plan write' ;;
        --tools|--allowed-tools|--disallowed-tools) choices='none lsp scout read_file edit_file apply_patch write_file delete_file move_file glob grep bash todo_write web_search web_fetch' ;;
        --output-format) choices='text json stream-json' ;;
        --input-format) choices='text stream-json' ;;
        --model|--fallback-model|--budget|--print|--name|--session-id) return ;;
        *) choices+='--help --version --plain --plan --arena --print --bg --worktree --tmux --continue --resume --cwd --storage --model --fallback-model --budget --session-id --name --no-session-persistence --output-format --input-format --json-schema --tools --allowed-tools --disallowed-tools --permission-mode --sandbox --no-network --add-dir' ;;
    esac
    COMPREPLY=( $(compgen -W "$choices" -- "$cur") )
}
complete -F _accordcode accordcode
