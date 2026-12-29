--!strict
-- fft plugin install examples/plugins/notices.lua
-- A simple scraper: one page, one entry per list item.
-- The tutorial in docs/plugins.md builds this plugin step by step.

local MONTHS: {[string]: number} = {
    January = 1, February = 2, March = 3, April = 4, May = 5, June = 6, July = 7,
    August = 8, September = 9, October = 10, November = 11, December = 12,
}

-- Content is HTML, so escape text before putting it there.
local function escape(text: string): string
    return (text:gsub("[&<>]", {["&"] = "&amp;", ["<"] = "&lt;", [">"] = "&gt;"}))
end

-- Reads dates such as "18 December 2026". Returns nil for any other text.
local function parse_date(ctx: Context, text: string): number?
    local day, month, year = text:match("^(%d+) (%a+) (%d+)$")
    if not (day and month and year and MONTHS[month]) then
        return nil
    end
    -- ctx.date raises an error for impossible dates such as 31 February.
    local iso = string.format("%s-%02d-%02d", year, MONTHS[month], tonumber(day) or 0)
    local ok, date = pcall(ctx.date, iso)
    return if ok then date else nil
end

return {
    api_version = 1,
    name = "notices",
    description = "Read dated notices from the example site.",
    hosts = {"localhost"},

    fetch = function(ctx: Context): Feed
        local page = ctx.http.get(ctx.config.url)
        local entries: {Entry} = {}
        for _, item in ipairs(page:html():select("#notices > li")) do
            local link = item:select_one("a[href]")
            if link then
                local entry: Entry = {url = link:link("href"), title = link:text()}

                -- For example "18 December 2026, Ferry Office"
                local meta = item:select_one(".meta")
                if meta then
                    local when, author = meta:text():match("^(.-), (.+)$")
                    entry.author = author
                    entry.published_at = parse_date(ctx, when or "")
                    if not entry.published_at then
                        ctx.log("No date for " .. link:text())
                    end
                end

                local text = item:select_one(".text")
                if text then
                    entry.content = "<p>" .. escape(text:text()) .. "</p>"
                end
                table.insert(entries, entry)
            end
        end
        -- A redesign should show up as an error, not as a feed that went quiet.
        assert(#entries > 0, "no notices found, has the page changed?")
        return {title = "Harbour Notices", site_url = page:url(), entries = entries}
    end,
}
