builtin typeset _specula_dir=$ZDOTDIR

if [[ -n ${SPECULA_ZSH_ZDOTDIR+set} ]]; then
  ZDOTDIR=$SPECULA_ZSH_ZDOTDIR
else
  builtin unset ZDOTDIR
fi
builtin unset SPECULA_ZSH_ZDOTDIR

if [[ -r ${ZDOTDIR-$HOME}/.zshenv ]]; then
  builtin source -- "${ZDOTDIR-$HOME}/.zshenv"
fi

if [[ -o interactive && -r $_specula_dir/specula-integration.zsh ]]; then
  builtin source -- "$_specula_dir/specula-integration.zsh"
fi
builtin unset _specula_dir
