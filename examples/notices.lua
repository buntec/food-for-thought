--!strict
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

return {
    api_version = 1,
    name = "notices",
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
                    local day, month, year = (when or ""):match("^(%d+) (%a+) (%d+)$")
                    if day and month and year and MONTHS[month] then
                        entry.published_at = ctx.date(
                            string.format("%s-%02d-%02d", year, MONTHS[month], tonumber(day) or 0)
                        )
                    else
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
