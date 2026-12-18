import { Fragment, memo } from 'react'
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog'
import { HStack, Layout, LayoutContent, VStack } from '@astryxdesign/core/Layout'
import { Kbd } from '@astryxdesign/core/Kbd'
import { List, ListItem } from '@astryxdesign/core/List'
import { Switch } from '@astryxdesign/core/Switch'
import { Heading, Text } from '@astryxdesign/core/Text'
import { shortcuts } from './shortcuts'

const groups = [...new Set(shortcuts.map(item => item.group))]

function Keys({ keys }: { keys: readonly string[] }) {
  return <HStack gap={1} vAlign="center">
    {keys.map((sequence, i) => <Fragment key={sequence}>
      {i > 0 && <Text color="secondary">or</Text>}
      {sequence.split(' ').map((key, j) => <Fragment key={key}>
        {j > 0 && <Text color="secondary">then</Text>}
        <Kbd keys={key} />
      </Fragment>)}
    </Fragment>)}
  </HStack>
}

export const ShortcutHelp = memo(function ShortcutHelp({ isOpen, onOpenChange, isEnabled, onEnabledChange }: {
  isOpen: boolean, onOpenChange: (isOpen: boolean) => void,
  isEnabled: boolean, onEnabledChange: (isEnabled: boolean) => void,
}) {
  return <Dialog isOpen={isOpen} onOpenChange={onOpenChange} width={520}>
    <Layout header={<DialogHeader title="Keyboard shortcuts" onOpenChange={onOpenChange} />}>
      <LayoutContent isScrollable>
        <VStack gap={4}>
          <Switch label="Use keyboard shortcuts" value={isEnabled} onChange={onEnabledChange}
            description="Turn these off if they get in the way of speech input or a screen reader." />
          {groups.map(group => <VStack key={group} gap={1}>
            <Heading level={3}>{group}</Heading>
            <List density="compact">
              {shortcuts.filter(item => item.group === group).map(item =>
                <ListItem key={item.action} label={<Text>{item.label}</Text>} endContent={<Keys keys={item.keys} />} />)}
            </List>
          </VStack>)}
        </VStack>
      </LayoutContent>
    </Layout>
  </Dialog>
})
