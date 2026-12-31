# Read the selected package manager on the machine of the play.
# The kernel and OS family are arguments. No playbook text is shell code.
set -eu
if [ "$1" != Linux ]; then
    echo "The package manager check requires Linux" >&2
    exit 1
fi

apt_flavor() {
    # Querying RPM for the owner of apt-get can create a database on disk.
    if [ -e /usr/bin/rpm ]; then
        echo "Cannot distinguish APT from APT-RPM without a potentially writable RPM query" >&2
        exit 1
    fi
    printf apt
}

case "$2" in
    debian)
        apt_flavor
        ;;
    redhat)
        if [ -e /run/ostree-booted ]; then
            printf atomic_container
            exit 0
        fi
        for program in /usr/bin/dnf /usr/bin/microdnf; do
            if [ -e "$program" ]; then
                target=$(readlink -f "$program")
                case "$target" in
                    /usr/bin/dnf5) printf dnf5 ;;
                    *) printf dnf ;;
                esac
                exit 0
            fi
        done
        printf unknown
        ;;
    alpine|arch|suse)
        # When several tools are installed the most specific match wins.
        for pair in /usr/sbin/installp:installp /usr/sbin/sorcery:sorcery \
            /usr/bin/swupd:swupd /usr/local/sbin/pkg:pkgng /usr/bin/xbps-install:xbps \
            /usr/bin/pkg:pkg5 /usr/sbin/pkgadd:svr4pkg /usr/bin/emerge:portage \
            /usr/sbin/swlist:swdepot /usr/sbin/pkg:pkgng /sbin/apk:apk \
            /opt/homebrew/bin/brew:homebrew /usr/local/bin/brew:homebrew \
            /opt/local/bin/port:macports /opt/tools/bin/pkgin:pkgin \
            /opt/local/bin/pkgin:pkgin /usr/pkg/bin/pkgin:pkgin /bin/opkg:opkg \
            /usr/bin/pacman:pacman /usr/sbin/urpmi:urpmi /usr/bin/zypper:zypper \
            /usr/bin/apt-get:apt /usr/bin/dnf5:dnf5 /usr/bin/dnf-3:dnf \
            /usr/bin/yum:dnf /usr/bin/rpm-ostree:atomic_container; do
            if [ -e "${pair%:*}" ]; then
                case "${pair#*:}" in
                    apt) apt_flavor ;;
                    *) printf %s "${pair#*:}" ;;
                esac
                exit 0
            fi
        done
        printf unknown
        ;;
    *)
        echo "Unsupported Linux family for the package manager check" >&2
        exit 1
        ;;
esac
