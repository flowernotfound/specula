builtin typeset -g _specula_command_ran=0
builtin typeset -g _specula_zle_hooked=0
builtin typeset -g _specula_prompt_start=$'%{\e]133;A;redraw=1\a%}'
builtin typeset -g _specula_prompt_end=$'%{\e]133;B\a%}'

_specula_mark() {
  builtin printf '\e]133;%s\a' "$1"
}

_specula_report_pwd() {
  builtin emulate -L zsh
  builtin setopt extended_glob
  builtin local LC_ALL=C
  builtin local encoded=${PWD//(#m)[^A-Za-z0-9\/._~-]/%${(l:2::0:)$(( [##16] #MATCH ))}}
  builtin printf '\e]7;file://%s%s\a' "$HOST" "$encoded"
}

_specula_precmd_first() {
  builtin local last_status=$?
  builtin emulate -L zsh
  if (( ! _specula_zle_hooked )); then
    _specula_zle_hooked=1
    builtin autoload -Uz add-zle-hook-widget
    \add-zle-hook-widget line-init _specula_line_init
  fi
  if (( _specula_command_ran )); then
    _specula_mark "D;$last_status"
    _specula_command_ran=0
  fi
  _specula_report_pwd
}

_specula_mark_prompt() {
  builtin emulate -L zsh
  [[ -o prompt_percent ]] || return 0
  [[ $PS1 == "$_specula_prompt_start"* ]] || PS1=$_specula_prompt_start$PS1
  if [[ $PS1 != *"$_specula_prompt_end" ]]; then
    builtin local trailing=${PS1##*[^%]}
    (( ${#trailing} % 2 )) && PS1+=%
    PS1+=$_specula_prompt_end
  fi
}

_specula_line_init() {
  builtin emulate -L zsh
  builtin local before=$PS1
  _specula_mark_prompt
  [[ $PS1 == "$before" ]] || builtin zle reset-prompt
}

_specula_preexec() {
  builtin emulate -L zsh
  _specula_command_ran=1
  _specula_mark C
}

precmd_functions=(_specula_precmd_first $precmd_functions _specula_mark_prompt)
preexec_functions+=(_specula_preexec)
