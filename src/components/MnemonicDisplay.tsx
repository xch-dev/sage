/** The words of a seed phrase, numbered so they can be written down and checked in order. */
export default function MnemonicDisplay({ mnemonic }: { mnemonic: string }) {
  const words = mnemonic ? mnemonic.split(' ') : [];

  return (
    <ol className='grid grid-cols-[repeat(auto-fill,minmax(6.5rem,1fr))] gap-2'>
      {words.map((word, index) => (
        <li
          // Position is part of a mnemonic word's identity and permits repeats.
          // eslint-disable-next-line react/no-array-index-key
          key={`${word}-${index}`}
          className='flex gap-2 rounded-md border px-2.5 py-1.5 text-sm'
        >
          <span className='min-w-4 select-none text-right text-muted-foreground'>
            {index + 1}
          </span>
          <span className='font-medium'>{word}</span>
        </li>
      ))}
    </ol>
  );
}
