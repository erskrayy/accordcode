_accordcode() {
    local cur=${COMP_WORDS[COMP_CWORD]} prev=${COMP_WORDS[COMP_CWORD-1]} choices
    COMPREPLY=()
    if (( COMP_CWORD == 1 )); then
        choices='agent resume connections claude '
    elif [[ ${COMP_WORDS[1]} == connections || ${COMP_WORDS[1]} == claude ]]; then
        if (( COMP_CWORD == 2 )); then
            compopt -o dirnames
        elif (( COMP_CWORD == 3 )) && [[ ${COMP_WORDS[1]} == connections ]]; then
            COMPREPLY=( $(compgen -W 'list add edit rekey delete activate model check test retry-cleanup' -- "$cur") )
        fi
        return
    fi
    case "$prev" in
        --cwd|--storage) compopt -o dirnames; return ;;
        --output-format) choices='text json stream-json' ;;
        --input-format) choices='text stream-json' ;;
        --model|--fallback-model|--budget|--print|--name|--session-id) return ;;
        *) choices+='--help --version --plain --plan --arena --print --continue --resume --cwd --storage --model --fallback-model --budget --session-id --name --no-session-persistence --output-format --input-format --tools --permission-mode' ;;
    esac
    COMPREPLY=( $(compgen -W "$choices" -- "$cur") )
}
complete -F _accordcode accordcode
