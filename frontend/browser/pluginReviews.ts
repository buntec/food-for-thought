import type { Inspection } from '../src/api.generated'

export function unused(): Inspection {
  return {
    candidate: { name: 'score', source: '\ufeff-- <img src=x>\r\n\r\nreturn {}\r\n', origin: 'file', hash: 'bytes', update: false, token: 'absent' },
    manifest: {
      name: 'score', description: '<img src=x> Scores', api_version: 1, hosts: [], config: { scale: 'number?' },
      fields: { 'score.points': { type: 'number', label: 'Points' } }, transform: true, fetch: true, transform_line: 1, fetch_line: 2,
    },
    installed: {
      name: 'score', state: 'missing', description: null, version: null, installed_hash: null, approved_hosts: null, origin: null,
      install_blocked: null, remove_blocked: 'file is missing', overwrite_required: false, api_version: null, hooks: [],
      config: {}, fields: {}, hosts: [], problems: ['missing plugin'], feeds: [],
    },
    new_hosts: [], uses: [], losses: [], changed: true,
  }
}

export function replacement(): Inspection {
  const review = unused()
  review.candidate.origin = { url: 'https://plugins.test/score.lua' }
  review.candidate.token = 'replacement'
  review.manifest.hosts = ['new.test', 'allowed.test']
  review.new_hosts = ['new.test']
  review.uses = [
    { usage: { global: true, id: null, hook: 'transform', url: null }, problem: null },
    { usage: { global: false, id: 1, hook: 'transform', url: 'https://feed1.test' }, problem: 'unknown option limit' },
    { usage: { global: false, id: 2, hook: 'fetch', url: 'https://feed2.test' }, problem: null },
  ]
  review.losses = [{ feed: 1, key: 'score.points', previous: 'text', replacement: 'number', values: 7 }]
  review.installed = {
    ...review.installed, state: 'edited', origin: 'file', version: 'old', installed_hash: 'original', api_version: 1,
    approved_hosts: ['old.test', 'allowed.test'], hosts: ['old.test', 'allowed.test'], hooks: ['transform'],
    config: { limit: 'number' }, fields: { 'score.points': { type: 'text', label: 'Points' } },
    overwrite_required: true, feeds: review.uses.map(item => item.usage), problems: [],
  }
  return review
}
