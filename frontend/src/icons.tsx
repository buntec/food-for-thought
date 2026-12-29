import { Star as Outline, type LucideProps } from 'lucide-react'

// The reader's icons beyond the names built into Astryx, named by what they stand for here. The theme's own are from
// Lucide too. Only those listed end up in the bundle.
export {
  Plus as Add, Sun as AppearanceLight, Moon as AppearanceDark, SunMoon as AppearanceSystem, ArrowRightLeft as Transfer,
  Pencil as Edit, Puzzle as Plugins, Download, Mail as Envelope, MailOpen as EnvelopeOpen, Rss as Feed, Folder, FolderPlus, Inbox,
  Keyboard, Link as Address, Merge, FileX as Missing, Newspaper as Article, RefreshCw as Refresh, Trash2 as Remove,
  Settings, LogOut as SignOut, Smartphone as Phone, History as Retention, Star, Tag, Tags, Minus as TakeAway,
} from 'lucide-react'

export function StarFilled(props: LucideProps) {
  return <Outline {...props} fill="currentColor" />
}
