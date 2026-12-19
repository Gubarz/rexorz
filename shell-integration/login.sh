#!/bin/sh
if [ -n "${2-}" ]; then export REX_APP="${REX_APP:-$2}"; fi
# Bash invoked as sh sets a private POSIXLY_CORRECT. Only inspect exported values.
if command printenv POSIXLY_CORRECT >/dev/null || command printenv POSIX_PEDANTIC >/dev/null; then
    exec "$1" --login -i
fi
case ":$(command printenv SHELLOPTS):" in *:posix:*) exec "$1" --login -i ;; esac
unset REX_BASH_PREVIOUS_ENV REX_BASH_DEFAULT_HISTFILE REX_BASH_DISABLE_INHERIT_ERREXIT
if [ "${ENV+x}" ]; then export REX_BASH_PREVIOUS_ENV="$ENV"; fi
if [ -z "${HISTFILE+x}" ]; then
    export REX_BASH_DEFAULT_HISTFILE=1 HISTFILE="$HOME/.bash_history"
fi
# shellcheck disable=SC3028
case ":${BASHOPTS-}:" in
    *:inherit_errexit:*) ;;
    *) export REX_BASH_DISABLE_INHERIT_ERREXIT=1 ;;
esac
case $0 in
    */*) REX_BASH_LOGIN_FILE=${0%/*}/login.bash ;;
    *) REX_BASH_LOGIN_FILE=./login.bash ;;
esac
export REX_BASH_LOGIN_FILE
# Expand the filename only once, including any literal shell characters.
# shellcheck disable=SC2016
export ENV='$REX_BASH_LOGIN_FILE'
exec "$1" --posix --login -i
