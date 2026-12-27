complete -c accordcode -f
complete -c accordcode -n '__fish_is_first_token' -a 'agent resume tasks connections claude'
set -l tasks 'set -l w (commandline -opc); test "$w[2]" = tasks'
set -l task_command "$tasks; and test (count \$w) -eq 2"
complete -c accordcode -n "$task_command" -a 'list logs attach queue stop resume clean'
complete -c accordcode -n "$task_command" -l help
complete -c accordcode -n "$tasks" -l storage -x -a '(__fish_complete_directories)'
complete -c accordcode -n 'set -l w (commandline -opc); test (count $w) -eq 2; and contains -- "$w[2]" connections claude' -a '(__fish_complete_directories)'
complete -c accordcode -n 'set -l w (commandline -opc); test (count $w) -eq 3; and test "$w[2]" = connections' -a 'list add edit rekey delete activate model check test retry-cleanup backup restore'
complete -c accordcode -n 'set -l w (commandline -opc); test (count $w) -eq 4; and test "$w[2]" = connections; and contains -- "$w[3]" backup restore' -a '(__fish_complete_path)'
set -l normal 'set -l w (commandline -opc); not contains -- "$w[2]" connections claude tasks'
for flag in help version plain plan arena continue resume no-session-persistence no-network bg tmux
    complete -c accordcode -n "$normal" -l $flag
end
for flag in print model fallback-model budget session-id name worktree
    complete -c accordcode -n "$normal" -l $flag -x
end
for flag in cwd storage add-dir
    complete -c accordcode -n "$normal" -l $flag -x -a '(__fish_complete_directories)'
end
complete -c accordcode -n "$normal" -l permission-mode -x -a "auto plan write"
complete -c accordcode -n "$normal" -l sandbox -x -a "read-only workspace-write"
complete -c accordcode -n "$normal" -l tools -l allowed-tools -l disallowed-tools -x -a "none lsp scout read_file edit_file apply_patch write_file delete_file move_file glob grep bash todo_write web_search web_fetch"
complete -c accordcode -n "$normal" -l json-schema -x
complete -c accordcode -n "$normal" -l output-format -x -a 'text json stream-json'
complete -c accordcode -n "$normal" -l input-format -x -a 'text stream-json'
