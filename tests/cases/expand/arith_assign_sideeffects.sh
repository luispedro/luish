set -a
: $((a_exp = 42))
set +a
$SH -c 'echo "exp=$a_exp"'
OPTIND=1
set -- -a -b
getopts ab opt; echo "opt1=$opt"
: $((OPTIND = 1))
getopts ab opt; echo "opt2=$opt"
