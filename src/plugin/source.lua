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
            local href = a:attr("href") or ""
            local url = href:find("%S") and a:link("href")
            local title = a:text()
            -- Skip links with credentials, which fft rejects.
            if url and not url:find("^https?://[^/]*@") and title:find("%S") then
                table.insert(entries, {url = url, title = title})
            end
        end
        ctx.log("Found " .. #entries .. " links")
        return {site_url = page:url(), entries = entries}
    end,
}
