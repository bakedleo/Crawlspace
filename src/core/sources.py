# Runs on the server, as root. Lists where apt gets packages from besides Ubuntu itself, or turns
# one of them on again, or all that an upgrade to a new release turned off:
# sources.py list | sources.py on ID CODENAME | sources.py back CODENAME
import glob, hashlib, os, re, subprocess, sys, tempfile

ETC = os.environ.get("CRAWLSPACE_ETC", "/etc/apt")
LOGS = os.environ.get("CRAWLSPACE_LOGS", "/var/log/dist-upgrade")
DONE = os.environ.get("CRAWLSPACE_DONE", "/var/lib/crawlspace/sources")
RELEASES = "bionic focal jammy kinetic lunar mantic noble oracular plucky questing resolute".split()
try:
    with open("/usr/share/distro-info/ubuntu.csv", encoding="utf-8") as h:
        RELEASES += [l.split(",")[2] for l in h if l.count(",") > 3]
except OSError:
    pass
UBUNTU = re.compile(r"^[a-z+]+:/*([^/]*\.)?ubuntu\.com(/|$)", re.I)


def field(text, name):
    m = re.search(r"^%s:[ \t]*(.*(?:\n[ \t].*)*)" % name, text, re.I | re.M)
    return m.group(1).split() if m else []


def site(uri):
    return re.sub(r"^[^/]*//([^/@]*@)?", "", uri).strip("/")


def entries():
    """file, start, end, text, on, uris, suites, components"""
    files = sorted(glob.glob(ETC + "/sources.list.d/*.sources")) + [ETC + "/sources.list"] + sorted(glob.glob(ETC + "/sources.list.d/*.list")) + sorted(glob.glob(ETC + "/sources.list.d/*.list.disabled"))
    for f in files:
        try:
            with open(f, encoding="utf-8", errors="surrogateescape", newline="") as h:
                text = h.read()
        except OSError:
            continue
        if f.endswith(".sources"):
            for m in re.finditer(r"(?:^[ \t]*\S.*(?:\n|\Z))+", text, re.M):
                part = re.sub(r"^#.*\n?", "", m.group(), flags=re.M)
                if "deb" in field(part, "Types") and field(part, "URIs"):
                    off = "".join(field(part, "Enabled")).lower() in ("no", "false", "without", "off", "disable")
                    yield f, m.start(), m.end(), m.group(), not off, field(part, "URIs"), field(part, "Suites"), field(part, "Components")
        else:
            for m in re.finditer(r"^[ \t]*(#[# \t]*)?deb[ \t]+(?:\[[^\]]*\][ \t]*)?([a-z+]+:/\S+)[ \t]+([^\s#]+)([^\n]*)", text, re.M):
                yield f, m.start(), m.end(), m.group(), not m.group(1), [m.group(2)], [m.group(3)], m.group(4).split("#")[0].split()


def by_upgrade():
    """What Ubuntu's upgrader says that it turned off. It leaves alone what was off already."""
    said = []
    for f in [LOGS + "/main.log"] + glob.glob(LOGS + "/*/main.log"):
        try:
            with open(f, encoding="utf-8", errors="replace") as h:
                said += re.findall(r"entry '((?:(?!entry ').)*?)' was disabled", h.read(), re.S)
        except OSError:
            pass
    return [set(re.findall(r"[a-z+]+:/[^\s']+", s)) for s in said]


def ident(e):
    return hashlib.sha256((e[0] + "\0" + e[3]).encode("utf-8", "surrogateescape")).hexdigest()[:16]


def name(e):
    """The same before and after a new release."""
    return " ".join([site(u) for u in e[5]] + sorted(e[7]))


def outside():
    return [e for e in entries() if not all(UBUNTU.match(u) for u in e[5])]


def rows():
    """Each source once, with whether it is on, or who turned it off: on, upgrade, off."""
    turned_off = [{site(u) for u in s} for s in by_upgrade()]
    rows, known = outside(), done()
    live = {name(e) for e in rows if e[4]}
    seen = set()
    for e in rows:
        key = (name(e), e[4], tuple(e[6]))
        if key in seen or not e[4] and name(e) in live:
            continue
        seen.add(key)
        sites = [site(u) for u in e[5]]
        moved_away = e[0].endswith(".disabled")
        why = "on" if e[4] else "off" if name(e) in known else "upgrade" if moved_away or " disabled on upgrade to " in e[3] or any(set(sites) & t for t in turned_off) else "off"
        yield why, e, " ".join(sites)


def show():
    for why, e, sites in rows():
        print("from=%s\t%s\t%s\t%s" % (why, ident(e), sites, " ".join(e[6])))


def done():
    """What was turned on again once. If somebody turns it off after that, it stays off."""
    try:
        with open(DONE, encoding="utf-8") as h:
            return h.read().splitlines()
    except OSError:
        return []


def back(now):
    for why, e, sites in list(rows()):
        if why == "upgrade" and turn_on(e, now) == 0:
            print("back=" + sites)


def moved(suite, now):
    """The same part of the new release: noble-stable becomes resolute-stable."""
    first, dash, rest = suite.partition("-")
    return now + dash + rest if first in RELEASES and first != now else suite


def turn_on(e, now):
    """0, or why not: 42 nothing for this release, 43 it changed meanwhile, 44 its key does not fit."""
    f, start, end, text = e[:4]
    if f.endswith(".sources"):
        lines, suites = [], False
        for l in text.splitlines(True):
            if re.match(r"Enabled:", l, re.I):
                continue
            if not l.startswith((" ", "\t", "#")):
                suites = bool(re.match(r"Suites:", l, re.I))
            if suites and not l.startswith("#"):
                l = re.sub(r"[^\s:]+(?!\S*:)", lambda m: moved(m.group(), now), l)
            lines.append(l)
        new, end_of_name = "".join(lines), ".sources"
    else:
        new = re.sub(r"^[ \t]*#[# \t]*", "", text)
        new = re.sub(r"[ \t]*# ?disabled on upgrade to .*", "", new)
        new = re.sub(r"(:/\S+[ \t]+)(\S+)", lambda m: m.group(1) + moved(m.group(2), now), new, count=1)
        end_of_name = ".list"
    # apt itself says whether there is something for this release, and whether its key fits
    with tempfile.TemporaryDirectory() as d:
        os.chmod(d, 0o755)
        one = d + "/one" + end_of_name
        with open(one, "w", encoding="utf-8", errors="surrogateescape", newline="") as h:
            h.write(new.rstrip("\n") + "\n")
        os.makedirs(d + "/lists/partial")
        r = subprocess.run(["apt-get", "-q", "update", "-o", "Dir::Etc::sourcelist=" + (one if end_of_name == ".list" else "/dev/null"), "-o", "Dir::Etc::sourceparts=" + (d if end_of_name == ".sources" else "/dev/null"),
                            "-o", "Dir::State::lists=" + d + "/lists", "-o", "APT::Update::Error-Mode=any", "-o", "Acquire::Retries=3", "-o", "Acquire::http::Timeout=15", "-o", "Acquire::https::Timeout=15",
                            "-o", "APT::Update::Post-Invoke::=", "-o", "APT::Sandbox::User=root"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if r.returncode:
        said = r.stdout.decode("utf-8", "replace")
        sys.stderr.write(said)
        return 44 if re.search(r"NO_PUBKEY|not signed|EXPKEYSIG|signatures? (?:were|was|couldn)|OpenPGP", said) and "404" not in said else 42
    with open(f, encoding="utf-8", errors="surrogateescape", newline="") as h:
        whole = h.read()
    if whole[start:end] != text:
        return 43
    if f.endswith(".disabled"):
        # (the upgrader put it there, out of a .list file that is gone since)
        to = f[: -len(".disabled")]
        if os.path.exists(to):
            return 43
        with open(to, "w", encoding="utf-8", errors="surrogateescape", newline="") as h:
            h.write(new.rstrip("\n") + "\n")
        return remember(e)
    temp = f + ".crawlspace"
    with open(temp, "w", encoding="utf-8", errors="surrogateescape", newline="") as h:
        h.write(whole[:start] + new + whole[end:])
    s = os.stat(f)
    os.chmod(temp, s.st_mode & 0o7777)
    os.chown(temp, s.st_uid, s.st_gid)
    os.replace(temp, f)
    return remember(e)


def remember(e):
    os.makedirs(os.path.dirname(DONE), exist_ok=True)
    with open(DONE, "a", encoding="utf-8") as h:
        h.write(name(e) + "\n")
    return 0


if sys.argv[1] == "list":
    show()
elif sys.argv[1] == "back":
    back(sys.argv[2])
else:
    one = next((e for e in outside() if not e[4] and ident(e) == sys.argv[2]), None)
    sys.exit(turn_on(one, sys.argv[3]) if one else 43)
