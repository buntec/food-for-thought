--!strict
-- fft plugin install examples/plugins/releases.lua
-- A JSON API: one entry per release. Subscribe with the address of the API.

local function escape(text: string): string
    return (text:gsub("[&<>]", {["&"] = "&amp;", ["<"] = "&lt;", [">"] = "&gt;"}))
end

return {
    api_version = 1,
    name = "releases",
    description = "Read releases from the example JSON API.",
    hosts = {"localhost"},
    config = {prereleases = "boolean?"}, -- Include beta versions

    fetch = function(ctx: Context): Feed
        local data = ctx.json.decode(ctx.http.get(ctx.config.url):text())
        local entries: {Entry} = {}
        for _, release in ipairs(data.releases) do
            if ctx.config.prereleases or not release.prerelease then
                local entry: Entry = {
                    -- IDs are strings. This one keeps the entry the same if its URL changes.
                    id = tostring(release.id),
                    url = release.url,
                    title = data.project .. " " .. release.version,
                    published_at = ctx.date(release.published),
                }
                -- JSON null isn't nil. Compare with ctx.json.null.
                if release.notes ~= ctx.json.null then
                    entry.content = "<p>" .. escape(release.notes):gsub("\n", "<br>") .. "</p>"
                end
                table.insert(entries, entry)
            end
        end
        return {
            title = data.project .. " releases",
            site_url = data.homepage,
            entries = entries,
        }
    end,
}
