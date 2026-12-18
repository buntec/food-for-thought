-- Keep the name in sync with the filename. List every host, including redirects.
return {
    api_version = 1,
    name = "NAME",
    hosts = {"example.com"},

    fetch = function(ctx)
        -- Pass the listing URL with --url. Change the selector to match your site.
        local page = ctx.http.get(ctx.config.url)
        local entries = {}
        for _, a in ipairs(page:html():select("a[href]")) do
            -- Resolve relative links against the page. The URL identifies the entry.
            local url = a:link("href")
            if url and a:text():find("%S") then
                table.insert(entries, {url = url, title = a:text()})
            end
        end
        ctx.log("Found " .. #entries .. " links")
        return {site_url = page:url(), entries = entries}
    end,
}
