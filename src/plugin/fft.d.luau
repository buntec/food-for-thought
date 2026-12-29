-- Type definitions for fft plugins, API version 1. Written by fft.
-- `fft plugin new` and `fft plugin types` replace this file, so don't edit it.
-- Editors read it, fft doesn't. See docs/plugin-api.md in the fft repository.

--- The options passed to a hook.
export type Config = {
	--- The subscription URL.
	url: string,
	--- The options declared under `config` in the plugin.
	[string]: any,
}

--- An element of a parsed page. Call its methods with a colon, as in `el:text()`.
declare extern type Element with
	--- All descendants matching a CSS selector, in document order. `{}` if there are none.
	function select(self, css: string): { Element }
	--- The first descendant matching a CSS selector.
	function select_one(self, css: string): Element?
	--- The text of the element and its descendants, with whitespace as in the page.
	function text(self): string
	--- An attribute as written in the page.
	function attr(self, name: string): string?
	--- A link attribute such as `href` as an absolute HTTP(S) URL.
	function link(self, name: string): string?
end

--- A fetched page. Call its methods with a colon, as in `page:html()`.
declare extern type Page with
	--- The final URL, after redirects.
	function url(self): string
	--- The body, decoded to UTF-8.
	function text(self): string
	--- The root element of the body, parsed as HTML.
	function html(self): Element
end

--- What fft provides to a hook.
export type Context = {
	--- The subscription URL and options.
	config: Config,
	http: {
		--- Fetches a page from a declared host. Raises an error unless it succeeds.
		get: (url: string) -> Page,
	},
	kv: {
		--- Reads a value this plugin stored earlier.
		get: (key: string) -> string?,
		--- Stores a value for later runs. Pass nil to delete it.
		set: (key: string, value: string?) -> nil,
	},
	--- Writes a message to the fft log.
	log: (message: string) -> nil,
	--- Parses an RFC 3339, RFC 2822 or HTML date to Unix seconds. Raises an error if invalid.
	date: (text: string) -> number,
	json: {
		--- JSON null. Decoded nulls equal this value, not nil.
		null: any,
		--- Parses JSON text. Raises an error if invalid.
		decode: (text: string) -> any,
		--- Writes a value as JSON text.
		encode: (value: any) -> string,
	},
}

--- A field declared by a plugin. Its key stays the same when its label changes.
export type ArticleField = {
	type: "number" | "text" | "boolean" | "timestamp",
	label: string,
}

--- An article. Set at least one of url, title and content.
export type Entry = {
	--- The site's own ID for the article, if it has one.
	id: string?,
	--- An absolute HTTP(S) URL.
	url: string?,
	--- Plain text.
	title: string?,
	--- Plain text.
	author: string?,
	--- Unix seconds, as returned by `ctx.date`.
	published_at: number?,
	--- Unix seconds, as returned by `ctx.date`.
	updated_at: number?,
	--- HTML. Escape plain text.
	content: string?,
	--- Output only, keyed as in this plugin's declaration. Timestamps are whole Unix seconds.
	fields: { [string]: number | string | boolean }?,
	--- Tags to add to the article. Only for transforms.
	tags: { string }?,
}

--- The result of `fetch`.
export type Feed = {
	--- The feed's name.
	title: string?,
	--- The address of the site, for people to visit.
	site_url: string?,
	entries: { Entry },
}

--- The table a plugin file returns, with fetch, transform or both.
export type Plugin = {
	api_version: number,
	--- The filename without `.lua`.
	name: string,
	--- One line of plain text, up to 256 UTF-8 bytes.
	description: string?,
	--- Every host the plugin fetches from, including redirects.
	hosts: { string },
	--- Options by name, with the type "string", "number" or "boolean". Add ? if optional.
	config: { [string]: string }?,
	--- Optional article fields for both hooks, by local key.
	fields: { [string]: ArticleField }?,
	fetch: ((ctx: Context) -> Feed)?,
	transform: ((ctx: Context, entry: Entry) -> Entry?)?,
}
