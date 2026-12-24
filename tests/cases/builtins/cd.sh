mkdir -p a/b
cd a/b; pwd
cd ..; pwd
cd -; cd - >/dev/null; pwd
cd /; pwd
cd /nonexistent 2>/dev/null; echo $?
cd; echo "$PWD" | grep -c test
pwd -Z 2>/dev/null; echo "pwdZ=$?"
pwd -PL >/dev/null; echo "pwdPL=$?"
