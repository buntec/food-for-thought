--!strict
-- fft plugin install examples/plugins/stories.lua
-- Several pages: follows "Older" links through a listing, then opens each story
-- for its date, author and full text.

local function escape(text: string): string
    return (text:gsub("[&<>]", {["&"] = "&amp;", ["<"] = "&lt;", [">"] = "&gt;"}))
end

local function read(ctx: Context, url: string): Entry
    local story = ctx.http.get(url):html()
    local entry: Entry = {url = url}
    local title = story:select_one("h1")
    if title then
        entry.title = title:text()
    end
    local author = story:select_one(".author")
    if author then
        entry.author = author:text()
    end
    local time = story:select_one("time[datetime]")
    if time then
        entry.published_at = ctx.date(time:attr("datetime") or "")
    end
    local paragraphs: {string} = {}
    for _, p in ipairs(story:select(".body p")) do
        table.insert(paragraphs, "<p>" .. escape(p:text()) .. "</p>")
    end
    if #paragraphs > 0 then
        entry.content = table.concat(paragraphs, "\n")
    end
    return entry
end

return {
    api_version = 1,
    name = "stories",
    description = "Follow older pages and read full stories on the example site.",
    hosts = {"localhost"},
    config = {pages = "number?"}, -- How far to go back, 2 pages by default

    fetch = function(ctx: Context): Feed
        -- Every refresh requests these pages again, so fetch no more than you need.
        -- fft keeps older articles that a refresh doesn't return.
        local pages: number = ctx.config.pages or 2
        local entries: {Entry} = {}
        local seen: {[string]: boolean} = {}
        local url: string? = ctx.config.url
        for _ = 1, pages do
            if not url or seen[url] then
                break
            end
            seen[url] = true
            local listing = ctx.http.get(url):html()
            for _, link in ipairs(listing:select(".stories a[href]")) do
                local target = link:link("href")
                -- A story can move to the next page while we read the listing.
                if target and not seen[target] then
                    seen[target] = true
                    table.insert(entries, read(ctx, target))
                end
            end
            local older = listing:select_one("a[rel=next]")
            url = if older then older:link("href") else nil
        end
        assert(#entries > 0, "no stories found, has the page changed?")
        return {title = "Tall Tales", site_url = ctx.config.url, entries = entries}
    end,
}
