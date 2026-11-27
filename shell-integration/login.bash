builtin unset ENV REX_BASH_LOGIN_FILE
if [[ -v REX_BASH_PREVIOUS_ENV ]]; then
    builtin export ENV="$REX_BASH_PREVIOUS_ENV"
    builtin unset REX_BASH_PREVIOUS_ENV
fi
builtin set +o posix
BASH_ARGV0=-${BASH##*/}
if [[ -v REX_BASH_DISABLE_INHERIT_ERREXIT ]]; then
    builtin shopt -u inherit_errexit 2>/dev/null || :
    builtin unset REX_BASH_DISABLE_INHERIT_ERREXIT
fi
if [[ -v REX_BASH_DEFAULT_HISTFILE ]]; then
    builtin export -n HISTFILE
    builtin unset REX_BASH_DEFAULT_HISTFILE
fi

# Interactive login Bash reads /etc/profile and the first readable user profile.
if [[ -r /etc/profile ]]; then builtin source /etc/profile; fi
if [[ -r ~/.bash_profile ]]; then
    builtin source ~/.bash_profile
elif [[ -r ~/.bash_login ]]; then
    builtin source ~/.bash_login
elif [[ -r ~/.profile ]]; then
    builtin source ~/.profile
fi
case ${BASH_SOURCE[0]} in
    */*) builtin source "${BASH_SOURCE[0]%/*}/rex.bash" ;;
    *) builtin source ./rex.bash ;;
esac
