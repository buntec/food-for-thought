-- Try this on stored articles with fft plugin test FILE --feed ID.
return {
    api_version = 1,
    name = "NAME",
    hosts = {}, -- No HTTP access needed.

    transform = function(ctx, entry)
        -- Return nil to drop an entry, or edit its fields and return it.
        ctx.log(entry.title or "Untitled")
        entry.tags = {"NAME"}
        return entry
    end,
}
