# Runs the Makefile `image-%` recipe against a fake nix build and a fake docker, and checks
# that it tags only the requested tag and drops the hash tag the tar loads under.
{ pkgs }:
pkgs.runCommand "image-load"
  {
    nativeBuildInputs = [ pkgs.gnumake ];
    makefile = ../Makefile;
  }
  ''
    fail() {
      echo "$1" >&2
      exit 1
    }

    mkdir bin
    cat > bin/docker <<EOF
    #!${pkgs.runtimeShell}
    echo "\$*" >> "$TMPDIR/docker.log"
    if [ "\$1" = load ]; then
      cat > /dev/null
      echo "Loaded image: bvw-server:0123456789abcdfghijklmnpqrsvwxyz"
    fi
    EOF
    chmod +x bin/docker
    export PATH="$PWD/bin:$PATH"
    touch image.tar

    run() {
      rm -f docker.log
      make --no-print-directory -f "$makefile" image-server HOST_SYSTEM=x86_64-linux \
        IMAGE_BUILD="echo $PWD/image.tar" IMAGE_CAT=cat "$@" > /dev/null
    }

    run BVW_IMAGE_TAG=s9
    expected="load
    tag bvw-server:0123456789abcdfghijklmnpqrsvwxyz bvw-server:s9
    rmi bvw-server:0123456789abcdfghijklmnpqrsvwxyz"
    [ "$(cat docker.log)" = "$expected" ] || fail "BVW_IMAGE_TAG=s9, docker calls: $(cat docker.log)"

    run
    grep -qx "tag bvw-server:0123456789abcdfghijklmnpqrsvwxyz bvw-server:dev" docker.log \
      || fail "default tag, docker calls: $(cat docker.log)"

    touch $out
  ''
