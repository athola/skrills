// Skrills Dashboard Client-Side Logic
(function() {
    const PAGE_SIZE = 50;     // installed skills shown at first, and per "Show more"
    const MAX_PAGE = 200;     // the API clamps `limit` to this
    const TOP_ROWS = 10;
    const RECENT_ROWS = 10;
    const HARNESS_LABELS = { claude: 'Claude Code', codex: 'Codex' };

    let report = { loads: 0, sessions: 0, by_harness: {}, skills: [], recent: [], scan: { complete: true } };
    let events = [];          // everything but skill loads
    let skills = [];
    let skillsTotal = null;   // unknown until the first answer
    let harness = null;       // null shows every harness
    let allLoads = false;
    let recentShown = RECENT_ROWS;
    let skillsShown = PAGE_SIZE;
    let sortOrder = 'discovery'; // 'discovery' | 'alpha'
    let openSkill = null;     // path of the skill whose details are open
    let skillRequest = 0;     // the newest skills request; older answers are dropped
    let lastUpdate = null;
    let cleanup = null;
    let soon = null;          // timer of the early refresh during the first import
    let missed = false;       // a refresh came due while the tab was hidden
    const openGroups = new Map(); // cleanup reason -> rows shown

    const CLEANUP_ROWS = 10;
    const CLEANUP_GROUPS = {
        old_version: {
            title: 'Old plugin versions',
            why: () => 'A newer version of the same plugin is installed beside these.',
        },
        copy: {
            title: 'Copies',
            why: () => 'Another skill for the same tool has the same name and description.',
        },
        no_description: {
            title: 'No readable description',
            why: () => 'Agents choose a skill by its description. These have none, or front matter that does not parse, '
                + 'so fix it if you want the skill. Many are notes rather than skills.',
        },
        unused: {
            title: 'Not used lately',
            why: days => 'No load recorded in the last ' + days + ' days.',
        },
    };

    // With --auth-token the API answers 401 to requests without the token.
    // The token comes from the page URL (`/#token=...`, never sent to the
    // server) or, after a 401, from the user; it is kept for this tab only.
    const TOKEN_KEY = 'skrills-auth-token';
    function readToken() {
        const match = /(?:^#|&)token=([^&]+)/.exec(window.location.hash);
        if (match) {
            const token = decodeURIComponent(match[1]);
            try { sessionStorage.setItem(TOKEN_KEY, token); } catch (e) { /* storage blocked: keep it in memory */ }
            history.replaceState(null, '', window.location.pathname);
            return token;
        }
        try { return sessionStorage.getItem(TOKEN_KEY); } catch (e) { return null; }
    }
    let authToken = readToken();
    let askedForToken = false;

    async function apiFetch(url) {
        const sent = authToken;
        const send = token => fetch(url, { headers: token ? { 'Authorization': 'Bearer ' + token } : {} })
            .catch(error => { throw Object.assign(error, { unreachable: true }); });
        const res = await send(sent);
        if (res.status !== 401) return res;
        if (authToken === sent && !askedForToken) {
            askedForToken = true;
            const entered = window.prompt('This skrills server needs its auth token:');
            if (entered) {
                authToken = entered.trim();
                try { sessionStorage.setItem(TOKEN_KEY, authToken); } catch (e) { /* storage blocked: keep it in memory */ }
            }
        }
        // Requests already in flight when the token was entered retry with it.
        return authToken === sent ? res : send(authToken);
    }

    const byId = id => document.getElementById(id);

    /** An element with a class and either text or child nodes. */
    function el(tag, className, content) {
        const node = document.createElement(tag);
        if (className) node.className = className;
        if (Array.isArray(content)) node.append(...content);
        else if (content != null) node.textContent = content;
        return node;
    }

    function countOf(n, noun) {
        return n.toLocaleString() + ' ' + noun + (n === 1 ? '' : 's');
    }

    function harnessLabel(name) {
        return HARNESS_LABELS[name] || name;
    }

    function swatch(name) {
        const mark = el('span', 'swatch');
        mark.dataset.harness = name;
        return mark;
    }

    /** A skill name with its plugin prefix set back, breakable after the colon. */
    function skillName(name) {
        const cut = name.lastIndexOf(':') + 1;
        if (!cut) return [name];
        return [el('span', 'prefix', name.slice(0, cut)), document.createElement('wbr'), name.slice(cut)];
    }

    async function readJson(res) {
        if (!res.ok) {
            const error = new Error('HTTP ' + res.status);
            error.status = res.status;
            throw error;
        }
        return res.json();
    }

    // Replacing nodes drops focus and closes what the reader opened, so each
    // list is rebuilt only when what it shows has changed.
    const drawn = {};
    function changed(list, state) {
        const key = JSON.stringify(state);
        if (drawn[list] === key) return false;
        drawn[list] = key;
        return true;
    }

    /** Rebuilds a list whose items carry `data-key`, leaving the focus on the
     *  control that had it, or its item's first, and the page where it is. */
    function rebuild(list, nodes) {
        const focused = document.activeElement;
        const item = list.contains(focused) ? focused.closest('[data-key]') : null;
        const at = item ? [...item.querySelectorAll('button')].indexOf(focused) : -1;
        list.replaceChildren(...nodes);
        if (!item) return;
        const buttons = [...list.children].find(node => node.dataset.key === item.dataset.key)?.querySelectorAll('button');
        (buttons?.[at] || buttons?.[0])?.focus({ preventScroll: true });
    }

    // ── Loading ──

    async function refresh() {
        const loads = section('skill loads', loadReport());
        const activity = section('recent activity', loadEvents());
        // Recent shows both, and does not wait for the slower requests.
        Promise.allSettled([loads, activity]).then(renderActivity);
        const results = await Promise.allSettled([
            loads,
            activity,
            section('installed skills', loadSkills()),
            section('MCP servers', loadMcpServers()),
            section('cleanup suggestions', loadCleanup()),
        ]);
        const failures = results.filter(r => r.status === 'rejected').map(r => r.reason);
        failures.forEach(e => console.error('Failed to refresh:', e));
        showNotice(failures);
        // The first import takes a while; show what it finds as it goes.
        clearTimeout(soon);
        if (report.scan?.complete === false) soon = setTimeout(refreshIfShown, 3000);
        if (failures.length < results.length) {
            lastUpdate = new Date();
            byId('last-update').textContent = lastUpdate.toLocaleTimeString();
        }
    }

    /** Names what a request was for, in case it fails. */
    function section(name, request) {
        return request.catch(error => { throw Object.assign(error, { section: name }); });
    }

    function showNotice(failures) {
        const notice = byId('notice');
        let text = '';
        if (failures.some(e => e.status === 401)) {
            text = 'This server needs its auth token. Reload the page to enter it.';
        } else if (failures.some(e => e.unreachable)) {
            text = lastUpdate
                ? 'Some of this page could not be refreshed. Check that skrills is still running.'
                : 'Could not read from skrills. Check that it is still running, then reload.';
        } else if (failures.length) {
            text = 'Could not read ' + failures.map(e => e.section).join(', ') + '. The skrills log says why.';
        } else if (report.scan?.last_error) {
            text = 'New skill loads are not being recorded: ' + report.scan.last_error;
        }
        if (notice.textContent !== text) notice.textContent = text;
        notice.hidden = !text;
    }

    async function loadReport() {
        report = await readJson(await apiFetch('/api/metrics/loads'));
        if (harness && !report.by_harness[harness]) harness = null;
        renderSummary();
        renderLoads();
        renderSkills();
    }

    async function loadEvents() {
        const data = await readJson(await apiFetch('/api/metrics/events'));
        events = data.events || [];
    }

    /** Reads as many skills as are shown. A to Z needs every skill, since the
     *  API pages through them in discovery order. */
    async function loadSkills() {
        const request = ++skillRequest;
        const order = sortOrder;
        const wanted = order === 'alpha' ? Infinity : skillsShown;
        const items = [];
        let total = Infinity;
        while (items.length < Math.min(wanted, total)) {
            const limit = Math.min(MAX_PAGE, wanted - items.length);
            const page = await readJson(await apiFetch('/api/skills?limit=' + limit + '&offset=' + items.length));
            total = page.total || 0;
            if (!page.items || page.items.length === 0) break;
            items.push(...page.items);
        }
        if (request !== skillRequest) return;
        if (order === 'alpha') items.sort((a, b) => displayName(a).localeCompare(displayName(b)));
        skills = items;
        skillsTotal = total;
        renderSkills();
    }

    async function loadMcpServers() {
        const res = await apiFetch('/api/mcp-servers');
        const data = await res.json();
        // Without --auth-token the list is withheld and `error` says why.
        renderMcpServers(res.ok ? data.servers || [] : [], res.ok ? null : data.error);
    }

    async function loadCleanup() {
        cleanup = await readJson(await apiFetch('/api/cleanup'));
        renderCleanup();
    }

    // ── Summary and filter ──

    function renderSummary() {
        const shown = harness ? report.by_harness[harness] : report;
        byId('headline').textContent = shown.loads
            ? countOf(shown.loads, 'skill load') + ' in ' + countOf(shown.sessions, 'session')
            : report.scan?.complete === false ? 'Reading past sessions' : 'No skill loads recorded yet';
        const used = rankedSkills().length;
        byId('skills-used').textContent = used ? countOf(used, 'different skill') + '. ' : '';

        const names = Object.keys(report.by_harness);
        const filters = byId('filters');
        filters.hidden = names.length === 0;
        if (changed('filters', names)) {
            filters.replaceChildren(...[null, ...names].map(name => {
                const button = el('button', '', name ? [swatch(name), harnessLabel(name)] : 'All');
                button.type = 'button';
                button.append(' ', el('span', 'count'));
                button.addEventListener('click', () => {
                    harness = name;
                    recentShown = RECENT_ROWS;
                    renderSummary();
                    renderLoads();
                    renderActivity();
                });
                return button;
            }));
        }
        [null, ...names].forEach((name, i) => {
            const button = filters.children[i];
            const loads = name ? report.by_harness[name].loads : report.loads;
            button.setAttribute('aria-pressed', String(name === harness));
            button.querySelector('.count').textContent = loads.toLocaleString();
        });
    }

    // ── Ranking ──

    /** Skills loaded in the chosen harness, most loaded first. */
    function rankedSkills() {
        if (!harness) return report.skills;
        return report.skills
            .filter(s => s.by_harness[harness])
            .map(s => ({ ...s, ...s.by_harness[harness], by_harness: { [harness]: s.by_harness[harness] } }))
            .sort((a, b) => b.loads - a.loads || b.sessions - a.sessions || a.skill_name.localeCompare(b.skill_name));
    }

    function renderLoads() {
        const ranked = rankedSkills();
        if (!changed('loads', [ranked, allLoads])) return;
        const more = byId('loads-more');
        more.hidden = ranked.length <= TOP_ROWS;
        more.textContent = allLoads ? 'Show top ' + TOP_ROWS : 'Show all ' + ranked.length;

        if (ranked.length === 0) {
            byId('loads-content').replaceChildren(el('p', 'empty',
                'Use a skill in Claude Code or Codex on this machine and it appears here within a minute.'));
            return;
        }

        const head = el('tr', '', [el('th', '', 'Skill'), el('th', 'number', 'Loads'), el('th', 'number', 'Sessions')]);
        [...head.children].forEach(th => { th.scope = 'col'; });
        const most = ranked[0].loads;
        const rows = ranked.slice(0, allLoads ? ranked.length : TOP_ROWS).map(s => {
            const name = el('th', 'load-name', [el('span', '', skillName(s.skill_name)), loadBar(s, most)]);
            name.scope = 'row';
            return el('tr', '', [
                name,
                el('td', 'number', s.loads.toLocaleString()),
                el('td', 'number sessions', s.sessions.toLocaleString()),
            ]);
        });
        byId('loads-content').replaceChildren(
            el('table', 'loads', [el('thead', '', [head]), el('tbody', '', rows)]));
    }

    /** Loads per harness on a scale shared by every row. */
    function loadBar(skill, most) {
        const parts = Object.entries(skill.by_harness);
        const bar = el('span', 'bar', parts.map(([name, count]) => {
            const part = swatch(name);
            part.style.width = (count.loads / most * 100) + '%';
            return part;
        }));
        const split = parts.map(([name, count]) => harnessLabel(name) + ' ' + count.loads).join(', ');
        bar.title = split;
        bar.setAttribute('role', 'img');
        bar.setAttribute('aria-label', split);
        return bar;
    }

    // ── Recent ──

    /** Milliseconds since the epoch, or 0 when unknown. SQLite writes UTC as
     *  `YYYY-MM-DD HH:MM:SS`, which Date would read as local time. */
    function eventTime(event) {
        const raw = event.created_at || '';
        return Date.parse(raw.includes('T') ? raw : raw.replace(' ', 'T') + 'Z') || 0;
    }

    /** What happened, to what: `{ name, note }`. */
    function describeEvent(event) {
        switch (event.type) {
        case 'Load':
            return { name: event.skill_name, note: '' };
        case 'SkillInvocation':
            return { name: event.skill_name || '', note: event.success ? 'Served over MCP' : 'Failed over MCP' };
        case 'Validation':
            return { name: event.skill_name || '', note: event.checks_failed?.length ? 'Validation failed' : 'Validation passed' };
        case 'Sync':
            return { name: 'Sync ' + (event.operation || ''), note: event.status || '' };
        case 'RuleTrigger':
            return { name: event.rule_name || '', note: 'Rule ' + (event.outcome || 'triggered') };
        default: {
            const { id, created_at, type, ...rest } = event;
            return { name: type || 'Event', note: JSON.stringify(rest).slice(0, 80) };
        }
        }
    }

    function dayLabel(time) {
        if (!time) return 'Undated';
        const day = new Date(time);
        const today = new Date();
        const yesterday = new Date(today.getFullYear(), today.getMonth(), today.getDate() - 1);
        if (day.toDateString() === today.toDateString()) return 'Today';
        if (day.toDateString() === yesterday.toDateString()) return 'Yesterday';
        const year = day.getFullYear() === today.getFullYear() ? undefined : 'numeric';
        return day.toLocaleDateString([], { weekday: 'long', month: 'long', day: 'numeric', year });
    }

    /** Newest first, with repeats on the same day folded into the latest one. */
    function recentGroups() {
        const loads = report.recent.map(load => ({ ...load, type: 'Load' }));
        const all = harness ? loads.filter(l => l.harness === harness) : loads.concat(events);
        all.sort((a, b) => eventTime(b) - eventTime(a));
        const groups = new Map();
        // The server sends the latest 100 of each kind; past 100 in the mix a
        // busier kind would be missing.
        all.slice(0, 100).forEach(event => {
            const time = eventTime(event);
            const day = dayLabel(time);
            const { name, note } = describeEvent(event);
            const key = [day, event.type, event.harness, name, note].join('\n');
            const group = groups.get(key);
            if (group) group.times += 1;
            else groups.set(key, { day, time, name, note, harness: event.harness, times: 1 });
        });
        return [...groups.values()];
    }

    function renderActivity() {
        const groups = recentGroups();
        if (!changed('activity', [groups, recentShown])) return;
        const list = byId('activity-list');
        byId('activity-more').hidden = groups.length <= recentShown;
        if (groups.length === 0) {
            list.replaceChildren(el('p', 'empty', 'Nothing recorded yet'));
            return;
        }

        const nodes = [];
        let day = null;
        let items = null;
        groups.slice(0, recentShown).forEach(group => {
            if (group.day !== day) {
                day = group.day;
                items = el('ul');
                nodes.push(el('h3', '', day), items);
            }
            const clock = group.time
                ? new Date(group.time).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
                : '';
            const from = group.harness ? harnessLabel(group.harness) : group.note;
            const note = el('span', 'note', group.harness ? [swatch(group.harness), from] : from);
            if (group.times > 1) note.append(', ' + countOf(group.times, 'time'));
            items.append(el('li', 'activity-item', [
                el('span', 'activity-name', skillName(group.name)), el('span', 'time', clock), note,
            ]));
        });
        list.replaceChildren(...nodes);
    }

    // ── Cleanup ──

    function shortDate(time) {
        return new Date(time).toLocaleDateString([], { month: 'short', day: 'numeric', year: 'numeric' });
    }

    function renderCleanup() {
        if (!changed('cleanup', [cleanup, [...openGroups]])) return;
        byId('cleanup').hidden = cleanup.suggested === 0;
        byId('cleanup-count').textContent = cleanup.suggested.toLocaleString();
        const limits = Object.entries(cleanup.short_history).map(([name, start]) =>
            ' ' + harnessLabel(name) + ' history here starts ' + shortDate(start) + ', so earlier use does not show.');
        byId('cleanup-intro').textContent = 'Of ' + countOf(cleanup.installed, 'installed skill')
            + ', these look redundant or out of use.' + limits.join('')
            + (cleanup.scan?.complete === false ? ' Unused skills are listed once past sessions have been read.' : '');

        rebuild(byId('cleanup-list'), cleanup.groups.map(cleanupGroup));
    }

    function cleanupGroup(group) {
        // A newer server may know a reason this page does not.
        const text = CLEANUP_GROUPS[group.reason] || { title: group.reason.replaceAll('_', ' '), why: () => '' };
        const shown = openGroups.get(group.reason);
        const toggle = el('button', 'row-toggle', [
            el('span', '', text.title), el('span', 'number', group.total.toLocaleString()),
        ]);
        toggle.type = 'button';
        toggle.setAttribute('aria-expanded', String(shown !== undefined));
        toggle.addEventListener('click', () => {
            if (shown === undefined) openGroups.set(group.reason, CLEANUP_ROWS);
            else openGroups.delete(group.reason);
            renderCleanup();
        });
        const item = el('li', 'cleanup-group', [toggle]);
        item.dataset.key = group.reason;
        if (shown === undefined) return item;

        const details = el('div', 'row-details', [
            el('p', '', text.why(cleanup.unused_days)),
            el('ul', '', group.items.slice(0, shown).map(entry => {
                const row = el('li', 'cleanup-item', [
                    el('span', '', skillName(entry.name)), el('span', 'note', entry.path),
                ]);
                if (group.reason === 'old_version') {
                    row.append(el('span', 'note', countOf(entry.skills, 'skill') + ', replaced by '
                        + entry.kept.split(/[\\/]/).pop()));
                } else if (entry.kept) row.append(el('span', 'note', 'Same as ' + entry.kept));
                else row.append(el('span', 'note', entry.last_used
                    ? 'Last loaded ' + shortDate(entry.last_used) : 'No load recorded'));
                if (entry.may_be_used_by) {
                    row.append(el('span', 'note', 'Also loaded by ' + entry.may_be_used_by.join(' and ')
                        + ', which record no use'));
                }
                return row;
            })),
        ]);
        if (shown < group.items.length) {
            const more = el('button', 'more', 'Show more');
            more.type = 'button';
            more.addEventListener('click', () => {
                openGroups.set(group.reason, shown + 20);
                renderCleanup();
            });
            details.append(more);
        } else {
            const listed = group.items.reduce((sum, entry) => sum + entry.skills, 0);
            if (listed < group.total) {
                details.append(el('p', 'note', 'These are the first ' + listed + ' of '
                    + group.total.toLocaleString() + '.'));
            }
        }
        item.append(details);
        return item;
    }

    // ── Installed skills ──

    /** Discovery names a skill by its file; the folder is the part people know. */
    function displayName(skill) {
        return skill.name.replace(/\/SKILL\.md$/i, '');
    }

    /** Loads recorded under the skill's directory name, its own name or both. */
    function loadsOf(skill) {
        const used = report.skills.filter(s => skill.usage_names.includes(s.skill_name));
        if (used.length < 2) return used[0];
        const sum = { loads: 0, sessions: 0, by_harness: {} };
        const add = (to, from) => { to.loads += from.loads; to.sessions += from.sessions; };
        used.forEach(s => {
            add(sum, s);
            Object.entries(s.by_harness).forEach(([name, count]) =>
                add(sum.by_harness[name] ??= { loads: 0, sessions: 0 }, count));
        });
        return sum;
    }

    function renderSkills() {
        const visible = skills.slice(0, skillsShown).map(skill => ({ ...skill, usage: loadsOf(skill) }));
        if (skillsTotal === null || !changed('skills', [visible, skillsTotal])) return;
        byId('skill-count').textContent = skillsTotal.toLocaleString();

        const left = skillsTotal - visible.length;
        const more = byId('skills-more');
        more.hidden = left <= 0;
        more.textContent = 'Show ' + Math.min(PAGE_SIZE, left) + ' more';

        const list = byId('skill-list');
        if (visible.length === 0) {
            list.replaceChildren(el('li', 'empty', 'No skills found'));
            return;
        }
        rebuild(list, visible.map(skillItem));
    }

    function skillItem(skill) {
        const button = el('button', 'row-toggle', [
            el('span', 'skill-name', displayName(skill)),
            el('span', 'skill-loads', skill.usage ? countOf(skill.usage.loads, 'load') : ''),
            el('span', 'skill-source', skill.source),
        ]);
        button.type = 'button';
        const item = el('li', 'skill-item', [button]);
        item.dataset.key = skill.path;

        const setOpen = open => {
            button.setAttribute('aria-expanded', String(open));
            item.querySelector('.skill-details')?.remove();
            if (open) item.append(skillDetails(skill));
        };
        button.addEventListener('click', () => {
            const opening = openSkill !== skill.path;
            if (openSkill !== null) {
                const other = byId('skill-list').querySelector('[aria-expanded="true"]');
                if (other && other !== button) {
                    // Closing one above would pull the tapped row off the screen.
                    const before = button.getBoundingClientRect().top;
                    other.setAttribute('aria-expanded', 'false');
                    other.parentElement.querySelector('.skill-details')?.remove();
                    window.scrollBy(0, button.getBoundingClientRect().top - before);
                }
            }
            openSkill = opening ? skill.path : null;
            setOpen(opening);
        });
        setOpen(openSkill === skill.path);
        return item;
    }

    function addEntry(dl, label, value) {
        dl.append(el('dt', '', label), el('dd', '', value));
    }

    function skillDetails(skill) {
        const details = el('div', 'row-details skill-details');
        details.append(el('p', '', skill.description || 'This skill has no description.'));
        const dl = el('dl');
        if (skill.usage) {
            Object.entries(skill.usage.by_harness).forEach(([name, count]) => {
                addEntry(dl, harnessLabel(name), countOf(count.loads, 'load') + ' in ' + countOf(count.sessions, 'session'));
            });
        } else {
            addEntry(dl, 'Loads', 'None recorded');
        }
        addEntry(dl, 'Path', skill.path);
        details.append(dl);

        apiFetch('/api/metrics/skills/' + encodeURIComponent(skill.name))
            .then(readJson)
            .then(data => {
                // Nothing served over MCP, so nothing was measured.
                if (!data.total_invocations) return;
                addEntry(dl, 'Served over MCP', countOf(data.total_invocations, 'time')
                    + (data.failed_invocations ? ', ' + data.failed_invocations + ' failed' : '')
                    + ', ' + data.avg_duration_ms.toFixed(1) + ' ms on average');
                if (data.total_tokens > 0) addEntry(dl, 'Tokens', data.total_tokens.toLocaleString());
            })
            .catch(e => console.error('Failed to fetch skill stats:', e));
        return details;
    }

    /** Changes what the skill list should hold; undone if it cannot be read. */
    async function changeSkills(change, undo) {
        change();
        try {
            await loadSkills();
        } catch (e) {
            undo();
            showNotice([Object.assign(e, { section: 'installed skills' })]);
        }
    }

    async function toggleSort() {
        const previous = sortOrder;
        await changeSkills(
            () => { sortOrder = previous === 'alpha' ? 'discovery' : 'alpha'; },
            () => { sortOrder = previous; });
        byId('sort-btn').textContent = sortOrder === 'alpha' ? 'Sort: A-Z' : 'Sort: Discovery';
    }

    // ── MCP servers ──

    function renderMcpServers(servers, unavailable) {
        if (!changed('mcp', [servers, unavailable])) return;
        byId('mcp-count').textContent = unavailable ? '' : servers.length;
        const list = byId('mcp-list');
        if (unavailable || servers.length === 0) {
            list.replaceChildren(el('p', 'empty', unavailable || 'No MCP servers found'));
            return;
        }
        list.replaceChildren(el('ul', '', servers.map(server => {
            const item = el('li', 'mcp-server-item', [
                el('span', 'mcp-server-name', server.name),
                el('span', 'note', server.source + ', ' + server.transport + (server.enabled ? '' : ', turned off')),
                el('code', '', [server.command, ...server.args].filter(Boolean).join(' ')),
            ]);
            if (server.allowed_tools.length) item.append(el('span', 'note', 'Allowed: ' + server.allowed_tools.join(', ')));
            if (server.disabled_tools.length) item.append(el('span', 'note', 'Disabled: ' + server.disabled_tools.join(', ')));
            return item;
        })));
    }

    function refreshIfShown() {
        missed = document.hidden;
        if (!missed) return refresh();
    }

    // Initialize once
    function init() {
        byId('sort-btn').addEventListener('click', toggleSort);
        byId('loads-more').addEventListener('click', () => { allLoads = !allLoads; renderLoads(); });
        byId('activity-more').addEventListener('click', () => { recentShown += 20; renderActivity(); });
        byId('skills-more').addEventListener('click', () => changeSkills(
            () => { skillsShown += PAGE_SIZE; },
            () => { skillsShown -= PAGE_SIZE; }));
        refresh();
        // A hidden tab reads nothing, and catches up once it is shown.
        setInterval(refreshIfShown, 30000);
        document.addEventListener('visibilitychange', () => {
            if (document.hidden || !missed) return;
            missed = false;
            refresh();
        });
    }

    if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', init);
    } else {
        init();
    }
})();
