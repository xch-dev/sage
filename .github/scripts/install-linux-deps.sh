#!/usr/bin/env bash
# Installs the system libraries Tauri needs on Ubuntu runners.
#
# Some GitHub runner images ship without the Ubuntu archive in their apt sources (only
# packages.microsoft.com), so `apt-get install` can't find any Ubuntu packages. Add the archive
# back when it's missing, then install.
set -euo pipefail

apt_opts=(-o Acquire::Retries=5 -o Acquire::http::Timeout=30)

if ! grep -rqsE 'ubuntu\.com/ubuntu' /etc/apt/sources.list /etc/apt/sources.list.d/; then
  . /etc/os-release
  case "$(dpkg --print-architecture)" in
    amd64 | i386) mirror=http://archive.ubuntu.com/ubuntu security=http://security.ubuntu.com/ubuntu ;;
    *) mirror=http://ports.ubuntu.com/ubuntu-ports security=http://ports.ubuntu.com/ubuntu-ports ;;
  esac
  echo "::warning::Ubuntu apt sources are missing on this runner image; adding them for ${VERSION_CODENAME}"
  sudo tee /etc/apt/sources.list.d/ubuntu-restored.sources >/dev/null <<SOURCES
Types: deb
URIs: ${mirror}
Suites: ${VERSION_CODENAME} ${VERSION_CODENAME}-updates ${VERSION_CODENAME}-backports
Components: main restricted universe multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg

Types: deb
URIs: ${security}
Suites: ${VERSION_CODENAME}-security
Components: main restricted universe multiverse
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
SOURCES
fi

sudo apt-get "${apt_opts[@]}" update
sudo apt-get "${apt_opts[@]}" install -y libgtk-3-dev libjavascriptcoregtk-4.1-dev libwebkit2gtk-4.1-dev
